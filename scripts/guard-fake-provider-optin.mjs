import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const defaultRepoRoot = path.resolve(__dirname, '..');
const defaultTargetFilePath = path.join('crates', 'brownie-cli', 'tests', 'cli_behavior.rs');

const FAKE_PROVIDER_ENV_NAME = 'BROWNIE_LLM_PROVIDER';
const INSTALLED_CLI_TRIGGER_PATTERN = /Command::new\(\s*&\s*installed\s*\)/u;
const FAKE_PROVIDER_OPT_IN_PATTERNS = [
  new RegExp(`\\.env\\s*\\(\\s*"${FAKE_PROVIDER_ENV_NAME}"`, 'u'),
  new RegExp(`\\.envs\\s*\\([^)]*"${FAKE_PROVIDER_ENV_NAME}"`, 'u')
];
const TOLERANCE_MARKERS = [
  'invoke_runtime_json',
  'task.list',
  'no_eligible_task',
  'unknown_nonterminal'
];

export function maskRustNonCode(sourceText) {
  let masked = '';
  let index = 0;
  const maskSpan = (start, end) => {
    masked += sourceText.slice(start, end).replace(/[^\r\n]/gu, ' ');
  };
  while (index < sourceText.length) {
    const character = sourceText[index];
    if (character === '/' && sourceText[index + 1] === '/') {
      const lineEnd = sourceText.indexOf('\n', index + 2);
      const nextIndex = lineEnd === -1 ? sourceText.length : lineEnd;
      maskSpan(index, nextIndex);
      index = nextIndex;
      continue;
    }
    if (character === '/' && sourceText[index + 1] === '*') {
      let depth = 1;
      let cursor = index + 2;
      while (cursor < sourceText.length && depth > 0) {
        if (sourceText[cursor] === '/' && sourceText[cursor + 1] === '*') {
          depth += 1;
          cursor += 2;
        } else if (sourceText[cursor] === '*' && sourceText[cursor + 1] === '/') {
          depth -= 1;
          cursor += 2;
        } else {
          cursor += 1;
        }
      }
      maskSpan(index, cursor);
      index = cursor;
      continue;
    }
    if (character === '"') {
      const rawPrefix = rawStringPrefixAt(sourceText, index);
      if (rawPrefix !== null) {
        const nextIndex = readRawString(sourceText, index, rawPrefix);
        maskSpan(index, nextIndex);
        index = nextIndex;
        continue;
      }
      const nextIndex = readRustString(sourceText, index);
      maskSpan(index, nextIndex);
      index = nextIndex;
      continue;
    }
    if (character === '\'') {
      const charLiteralLength = rustCharLiteralLengthAt(sourceText, index);
      if (charLiteralLength !== null) {
        maskSpan(index, index + charLiteralLength);
        index += charLiteralLength;
        continue;
      }
      masked += character;
      index += 1;
      continue;
    }
    masked += character;
    index += 1;
  }
  return masked;
}

function rawStringPrefixAt(sourceText, quoteIndex) {
  let hashCount = 0;
  let cursor = quoteIndex - 1;
  while (sourceText[cursor] === '#') {
    hashCount += 1;
    cursor -= 1;
  }
  if (sourceText[cursor] !== 'r') {
    return null;
  }
  // Rust allows an optional `b` byte prefix: br#"..."#
  let prefixStart = cursor - 1;
  if (sourceText[prefixStart] === 'b') {
    prefixStart -= 1;
  }
  const preceding = sourceText[prefixStart];
  if (preceding !== undefined && /[A-Za-z0-9_]/u.test(preceding)) {
    return null;
  }
  return hashCount;
}

function readRawString(sourceText, quoteIndex, hashCount) {
  const openingQuote = sourceText.indexOf('"', quoteIndex);
  if (openingQuote === -1) {
    return sourceText.length;
  }
  let cursor = openingQuote + 1;
  const closingQuote = hashCount === 0 ? '"' : `"${'#'.repeat(hashCount)}`;
  while (cursor < sourceText.length) {
    const found = sourceText.indexOf(closingQuote, cursor);
    if (found !== -1) {
      return found + closingQuote.length;
    }
  }
  return sourceText.length;
}

function readRustString(sourceText, startIndex) {
  let index = startIndex + 1;
  while (index < sourceText.length) {
    const character = sourceText[index];
    if (character === '\\') {
      index += 2;
      continue;
    }
    if (character === '"') {
      return index + 1;
    }
    index += 1;
  }
  return sourceText.length;
}

function rustCharLiteralLengthAt(sourceText, startIndex) {
  let index = startIndex + 1;
  if (sourceText[index] === '\\') {
    index += 2;
    while (sourceText[index] === '\\' && index < sourceText.length) {
      index += 1;
    }
  } else {
    index += 1;
  }
  if (sourceText[index] !== '\'') {
    return null;
  }
  return index + 1 - startIndex;
}

export function maskRustComments(sourceText) {
  let masked = '';
  let index = 0;
  const maskSpan = (start, end) => {
    masked += sourceText.slice(start, end).replace(/[^\r\n]/gu, ' ');
  };
  while (index < sourceText.length) {
    const character = sourceText[index];
    if (character === '/' && sourceText[index + 1] === '/') {
      const lineEnd = sourceText.indexOf('\n', index + 2);
      const nextIndex = lineEnd === -1 ? sourceText.length : lineEnd;
      maskSpan(index, nextIndex);
      index = nextIndex;
      continue;
    }
    if (character === '/' && sourceText[index + 1] === '*') {
      let depth = 1;
      let cursor = index + 2;
      while (cursor < sourceText.length && depth > 0) {
        if (sourceText[cursor] === '/' && sourceText[cursor + 1] === '*') {
          depth += 1;
          cursor += 2;
        } else if (sourceText[cursor] === '*' && sourceText[cursor + 1] === '/') {
          depth -= 1;
          cursor += 2;
        } else {
          cursor += 1;
        }
      }
      maskSpan(index, cursor);
      index = cursor;
      continue;
    }
    masked += character;
    index += 1;
  }
  return masked;
}

export function findInstalledCliTestFunctions(sourceText) {
  const masked = maskRustNonCode(sourceText);
  // Comments are masked but string literals are kept, so structural markers
  // that live inside string literals (env var names, asserted statuses)
  // remain visible while comments cannot fake them.
  const commentsMasked = maskRustComments(sourceText);
  const declarationPattern = /#\s*\[\s*test\s*\]\s*\n\s*fn\s+([A-Za-z0-9_]+)/gu;
  const functions = [];
  let match;
  while ((match = declarationPattern.exec(masked)) !== null) {
    const name = match[1];
    const bodyStart = masked.indexOf('{', declarationPattern.lastIndex - 1);
    if (bodyStart === -1) {
      continue;
    }
    let depth = 0;
    let bodyEnd = masked.length;
    for (let index = bodyStart; index < masked.length; index += 1) {
      if (masked[index] === '{') {
        depth += 1;
      } else if (masked[index] === '}') {
        depth -= 1;
        if (depth === 0) {
          bodyEnd = index + 1;
          break;
        }
      }
    }
    functions.push({
      name,
      line: sourceText.slice(0, match.index).split('\n').length,
      body: sourceText.slice(match.index, bodyEnd),
      codeBody: commentsMasked.slice(match.index, bodyEnd)
    });
  }
  return functions;
}

export function classifyInstalledCliTestFunction(functionEntry) {
  // Structural detection (CLI trigger, opt-in) runs against code with
  // comments masked, so comment text cannot fake an opt-in.
  const codeBody = functionEntry.codeBody ?? functionEntry.body;
  const triggersInstalledCli = INSTALLED_CLI_TRIGGER_PATTERN.test(codeBody);
  const optedIn = FAKE_PROVIDER_OPT_IN_PATTERNS.some((pattern) => pattern.test(codeBody));
  // Tolerance markers usually live inside asserted string literals
  // (e.g. contains("no_eligible_task")), which survive comment masking.
  const toleranceMarkers = TOLERANCE_MARKERS.filter((marker) => codeBody.includes(marker));
  return {
    name: functionEntry.name,
    line: functionEntry.line,
    triggersInstalledCli,
    optedIn,
    toleranceMarkers
  };
}

export function findFakeProviderOptInGaps(sourceText) {
  const results = findInstalledCliTestFunctions(sourceText)
    .map(classifyInstalledCliTestFunction)
    .filter((result) => result.triggersInstalledCli && !result.optedIn);
  return {
    violations: results
      .filter((result) => result.toleranceMarkers.length === 0)
      .map(({ name, line }) => ({ name, line })),
    tolerated: results
      .filter((result) => result.toleranceMarkers.length > 0)
      .map((result) => ({
        name: result.name,
        line: result.line,
        toleranceMarkers: result.toleranceMarkers
      }))
  };
}

export function validateFakeProviderOptIn(filePath, options = {}) {
  const repoRoot = options.repoRoot ?? defaultRepoRoot;
  const absolutePath = path.resolve(repoRoot, filePath);
  const sourceText = fs.readFileSync(absolutePath, 'utf8');
  const gaps = findFakeProviderOptInGaps(sourceText);
  return {
    valid: gaps.violations.length === 0,
    filePath,
    violations: gaps.violations,
    tolerated: gaps.tolerated
  };
}

function main() {
  const filePath = process.argv[2] ?? defaultTargetFilePath;
  const result = validateFakeProviderOptIn(filePath);
  for (const tolerated of result.tolerated) {
    console.warn(
      `warning: ${filePath}:${tolerated.line} test ${tolerated.name} invokes the installed CLI without ` +
      `${FAKE_PROVIDER_ENV_NAME} opt-in but tolerates non-LLM outcomes ` +
      `(${tolerated.toleranceMarkers.join(', ')}).`
    );
  }
  if (!result.valid) {
    for (const violation of result.violations) {
      console.error(
        `${filePath}:${violation.line} test ${violation.name} invokes the installed CLI ` +
        `without the ${FAKE_PROVIDER_ENV_NAME} opt-in and without a non-LLM tolerance marker. ` +
        `Add .env("${FAKE_PROVIDER_ENV_NAME}", "fake") or make the assertions tolerate ` +
        `no_eligible_task/unknown_nonterminal outcomes.`
      );
    }
    process.exit(1);
  }
  console.log(
    `All installed-CLI integration tests in ${filePath} carry the ${FAKE_PROVIDER_ENV_NAME} opt-in ` +
    `or an explicit non-LLM tolerance marker (${result.tolerated.length} tolerated).`
  );
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  main();
}