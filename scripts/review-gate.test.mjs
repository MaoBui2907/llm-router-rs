/**
 * Tests for `scripts/review-gate.mjs` + `decideReview` (HYP-425).
 *
 *   node --test scripts/review-gate.test.mjs
 *
 * Không mạng, không gọi `multica` thật: CLI là shim bash trên `PATH` ghi lại argv
 * và trả fixture. Mỗi ca ở AC-2/AC-3 có ít nhất một test ở mức hàm thuần và một
 * test ở mức tiến trình (exit code + bất biến "bị chặn thì không ghi trạng thái").
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, rmSync, chmodSync, existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { decideReview, headMatches, parseHeadSha, parseVerdicts } from './lib/issue-gate.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const SCRIPT = join(HERE, 'review-gate.mjs');

const QA = '6cd8ed40-40fc-4231-be2a-adaae79e74d4';
const CTO = 'b66756f8-9fea-4c67-8c5a-b63fa0de101b';
const ENGINEER = '377b6e0a-63c4-4f0b-affc-6ea1a0e8b547';
const STRANGER = '5d257457-3d25-48ab-897d-2886c54dabe0';
const ISSUE = '01a25ae0-f9dc-7b3e-8b52-c56b02517463';

const HEAD = 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678';
const HEAD_SHORT = HEAD.slice(0, 12);
const OTHER_HEAD = 'ffffffffffffffffffffffffffffffffffffffff';

/** @param {string} body @param {string} authorId @param {string} createdAt */
function comment(body, authorId, createdAt, id = `c-${createdAt}`) {
  return { id, author_id: authorId, author_type: 'agent', content: body, created_at: createdAt };
}

/** Verdict comment đúng định dạng bắt buộc. */
function verdict(kind, result, authorId, createdAt, head = HEAD, id = `v-${createdAt}`) {
  const headLine = head === null ? '' : `Head SHA: ${head}\nBranch: agent/engineer/test\n`;
  return comment(`## ${kind} — ${result}\n${headLine}`, authorId, createdAt, id);
}

const BASE = { reviewers: [QA, CTO], codeAuthors: [ENGINEER], headSha: HEAD };

// --------------------------------------------------------------- pure: helper

test('parseHeadSha: nhận dạng viết thường, in đậm, backtick; từ chối sha rác', () => {
  assert.equal(parseHeadSha(`Head SHA: ${HEAD}`), HEAD);
  assert.equal(parseHeadSha(`**Head SHA:** \`${HEAD_SHORT}\``), HEAD_SHORT);
  assert.equal(parseHeadSha(`head sha:  ${HEAD.toUpperCase()}`), HEAD);
  assert.equal(parseHeadSha('Head SHA: không-phải-sha'), null);
  assert.equal(parseHeadSha('nhắc tới Head SHA: abc trong câu văn'), null);
  assert.equal(parseHeadSha('## QA — PASS\nkhông có dòng head'), null);
  assert.equal(parseHeadSha(undefined), null);
});

test('headMatches: bằng hẳn hoặc tiền tố ≥7 ký tự; khác thì false', () => {
  assert.equal(headMatches(HEAD, HEAD), true);
  assert.equal(headMatches(HEAD_SHORT, HEAD), true);
  assert.equal(headMatches(HEAD, HEAD_SHORT), true);
  assert.equal(headMatches(OTHER_HEAD, HEAD), false);
  assert.equal(headMatches(HEAD.slice(0, 4), HEAD), false, 'sha ngắn hơn 7 ký tự không được tính');
  assert.equal(headMatches(null, HEAD), false);
  assert.equal(headMatches(HEAD, ''), false);
});

test('parseVerdicts gắn headSha/branch vào verdict (không phá hợp đồng cũ)', () => {
  const parsed = parseVerdicts([verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')]);
  assert.equal(parsed.length, 1);
  assert.equal(parsed[0].kind, 'QA');
  assert.equal(parsed[0].headSha, HEAD);
  assert.equal(parsed[0].branch, 'agent/engineer/test');
  const missing = parseVerdicts([verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', null)]);
  assert.equal(missing[0].headSha, null);
});

// ------------------------------------------------------- pure: AC-2 / AC-3

test('AC-3: PASS của reviewer trên đúng head → allow', () => {
  const decision = decideReview([verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')], BASE);
  assert.equal(decision.outcome, 'allow');
  assert.equal(decision.code, 'PASS');
  assert.equal(decision.reason, '');
  assert.equal(decision.headSha, HEAD);
});

test('AC-3: PASS ghi sha ngắn của đúng head vẫn allow', () => {
  const decision = decideReview(
    [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', HEAD_SHORT)],
    BASE,
  );
  assert.equal(decision.outcome, 'allow');
});

test('AC-2: chưa có verdict → NONE, block', () => {
  const decision = decideReview([comment('## Bàn giao — head abc', ENGINEER, '2026-12-09T19:00:00+07:00')], BASE);
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'NONE');
  assert.match(decision.reason, /chưa có verdict/);
});

test('AC-2: verdict gần nhất là FAIL → block (kể cả khi trước đó có PASS đúng head)', () => {
  const decision = decideReview(
    [
      verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00'),
      verdict('QA', 'FAIL', QA, '2026-12-09T21:00:00+07:00'),
    ],
    BASE,
  );
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'FAIL');
  assert.match(decision.reason, /FAIL/);
});

test('BLOCKED của reviewer chặn cổng, không rơi về PASS cũ', () => {
  const decision = decideReview(
    [
      verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00'),
      verdict('QA', 'BLOCKED', QA, '2026-12-09T21:00:00+07:00'),
    ],
    BASE,
  );
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'FAIL');
  assert.match(decision.reason, /BLOCKED/);
});

test('AC-2: PASS nhưng Head SHA khác head đang xét → HEAD_MISMATCH, block', () => {
  const decision = decideReview(
    [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', OTHER_HEAD)],
    BASE,
  );
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'HEAD_MISMATCH');
  assert.match(decision.reason, /head đã đổi/);
  assert.match(decision.reason, new RegExp(OTHER_HEAD));
  assert.match(decision.reason, new RegExp(HEAD));
});

test('AC-2: head đổi sau PASS → block, kể cả khi verdict mới nhất vẫn là PASS cũ', () => {
  const decision = decideReview(
    [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', HEAD)],
    { ...BASE, headSha: OTHER_HEAD },
  );
  assert.equal(decision.code, 'HEAD_MISMATCH');
});

test('AC-1: verdict thiếu dòng Head SHA → không được tính, NO_HEAD_SHA, block', () => {
  const decision = decideReview(
    [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', null)],
    BASE,
  );
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'NO_HEAD_SHA');
  assert.match(decision.reason, /Head SHA/);
});

test('AC-2: PASS do người viết code viết → SELF_REVIEW, block (kể cả khi là reviewer hợp lệ)', () => {
  const decision = decideReview(
    [verdict('QA', 'PASS', ENGINEER, '2026-12-09T20:00:00+07:00')],
    { reviewers: [QA, ENGINEER], codeAuthors: [ENGINEER], headSha: HEAD },
  );
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'SELF_REVIEW');
  assert.match(decision.reason, /tự nghiệm thu/);
});

test('AC-2: verdict do agent không phải reviewer → UNVERIFIED, block', () => {
  const decision = decideReview(
    [verdict('QA', 'PASS', STRANGER, '2026-12-09T20:00:00+07:00')],
    BASE,
  );
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'UNVERIFIED');
  assert.match(decision.reason, /không phải của reviewer/);
});

test('verdict rác của agent khác đăng sau PASS hợp lệ vẫn khoá cổng (không lặng lẽ bỏ qua)', () => {
  const decision = decideReview(
    [
      verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00'),
      verdict('QA', 'PASS', STRANGER, '2026-12-09T21:00:00+07:00'),
    ],
    BASE,
  );
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'UNVERIFIED');
});

test('thiếu reviewer hoặc head không hợp lệ → ném lỗi cấu hình (không có đường lách)', () => {
  assert.throws(() => decideReview([], { codeAuthors: [], headSha: HEAD }), /reviewer/);
  assert.throws(() => decideReview([], { reviewers: [QA], headSha: '' }), /head/);
  assert.throws(() => decideReview([], { reviewers: [QA], headSha: 'xyz' }), /head/);
});

test('input rác không crash: null, mảng rỗng, comment thiếu content', () => {
  assert.equal(decideReview([], BASE).code, 'NONE');
  assert.equal(decideReview(null, BASE).code, 'NONE');
  assert.equal(decideReview([{ id: 'x' }, null, 42], BASE).code, 'NONE');
});

// ------------------------------------------------------------------ process

const SHIM = `#!/usr/bin/env bash
set -u
printf '%s\\n' "$*" >> "$GATE_TEST_RECORD"
if [ "\${1:-} \${2:-}" = "issue comment" ]; then
  cat "$GATE_TEST_COMMENTS"
  exit "\${GATE_TEST_LIST_EXIT:-0}"
fi
if [ "\${1:-} \${2:-}" = "issue get" ]; then
  cat "$GATE_TEST_ISSUE"
  exit "\${GATE_TEST_GET_EXIT:-0}"
fi
if [ "\${1:-} \${2:-}" = "issue status" ]; then
  printf '%s\\n' "\${GATE_TEST_STATUS_STDOUT:-{\\"id\\":\\"$3\\",\\"status\\":\\"$4\\"}}"
  if [ -n "\${GATE_TEST_STATUS_STDERR:-}" ]; then printf '%s\\n' "$GATE_TEST_STATUS_STDERR" >&2; fi
  exit "\${GATE_TEST_STATUS_EXIT:-0}"
fi
printf 'unexpected command: %s\\n' "$*" >&2
exit 64
`;

/**
 * @param {{comments?: unknown[], args: string[], assignee?: string|null, statusExit?: number,
 *          statusStderr?: string, listExit?: number, getExit?: number, cwd?: string}} scenario
 */
function runGate(scenario) {
  const dir = mkdtempSync(join(tmpdir(), 'review-gate-test-'));
  const bin = join(dir, 'bin');
  mkdirSync(bin);
  const shim = join(bin, 'multica');
  writeFileSync(shim, SHIM);
  chmodSync(shim, 0o755);

  const record = join(dir, 'argv.log');
  const commentsFile = join(dir, 'comments.json');
  const issueFile = join(dir, 'issue.json');
  writeFileSync(record, '');
  writeFileSync(commentsFile, JSON.stringify(scenario.comments ?? []));
  writeFileSync(
    issueFile,
    JSON.stringify(
      scenario.assignee === null
        ? { id: ISSUE, assignee_id: null, assignee_type: null }
        : { id: ISSUE, assignee_id: scenario.assignee ?? ENGINEER, assignee_type: 'agent' },
    ),
  );

  const env = { ...process.env };
  delete env.MULTICA_CLI_PATH;
  env.PATH = `${bin}:${env.PATH}`;
  env.GATE_TEST_RECORD = record;
  env.GATE_TEST_COMMENTS = commentsFile;
  env.GATE_TEST_ISSUE = issueFile;
  env.GATE_TEST_STATUS_EXIT = String(scenario.statusExit ?? 0);
  env.GATE_TEST_STATUS_STDERR = scenario.statusStderr ?? '';
  env.GATE_TEST_LIST_EXIT = String(scenario.listExit ?? 0);
  env.GATE_TEST_GET_EXIT = String(scenario.getExit ?? 0);

  const result = spawnSync(process.execPath, [SCRIPT, ...scenario.args], {
    encoding: 'utf8',
    env,
    cwd: scenario.cwd ?? dir,
  });

  const argv = readFileSync(record, 'utf8').split('\n').filter(Boolean);
  rmSync(dir, { recursive: true, force: true });

  return {
    code: result.status,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
    argv,
    statusCalls: argv.filter((line) => line.startsWith('issue status')),
  };
}

const ARGS = ['done', '--issue', ISSUE, '--reviewer', QA, '--head', HEAD];

test('AC-3 (CLI): PASS đúng head → exit 0, ghi `issue status` đúng một lần', () => {
  const run = runGate({ comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')], args: ARGS });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.equal(run.statusCalls[0], `issue status ${ISSUE} done --output json`);
  assert.match(run.stdout, /PASS→allow/);
  assert.match(run.stdout, new RegExp(`head đang xét: ${HEAD} \\(nguồn: --head\\)`));
});

test('AC-3 (CLI): --dry-run không ghi gì', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')],
    args: [...ARGS, '--dry-run'],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /không ghi trạng thái/);
});

test('AC-2 (CLI): chưa có verdict → exit 1, không ghi', () => {
  const run = runGate({ comments: [], args: ARGS });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /chưa có verdict/);
});

test('AC-2 (CLI): FAIL gần nhất → exit 1, không ghi', () => {
  const run = runGate({
    comments: [
      verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00'),
      verdict('QA', 'FAIL', QA, '2026-12-09T21:00:00+07:00'),
    ],
    args: ARGS,
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /FAIL/);
});

test('AC-2 (CLI): PASS trên head khác → exit 1, không ghi', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', OTHER_HEAD)],
    args: ARGS,
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0, `đã ghi: ${run.statusCalls.join(' | ')}`);
  assert.match(run.stderr, /HEAD_MISMATCH|head đã đổi/);
  assert.match(run.stdout, /HEAD_MISMATCH→block/);
});

test('AC-2 (CLI): BLOCKED gần nhất → exit 1, không ghi', () => {
  const run = runGate({
    comments: [
      verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00'),
      verdict('QA', 'BLOCKED', QA, '2026-12-09T21:00:00+07:00'),
    ],
    args: ARGS,
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /BLOCKED/);
});

test('AC-1 (CLI): verdict thiếu Head SHA → exit 1, không ghi', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', null)],
    args: ARGS,
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /NO_HEAD_SHA→block/);
});

test('AC-2 (CLI): PASS do người viết code (assignee) → exit 1, không ghi', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', ENGINEER, '2026-12-09T20:00:00+07:00')],
    args: ['done', '--issue', ISSUE, '--reviewer', QA, '--reviewer', ENGINEER, '--head', HEAD],
    assignee: ENGINEER,
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /SELF_REVIEW→block/);
});

test('AC-2 (CLI): PASS do agent lạ → exit 1, không ghi', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', STRANGER, '2026-12-09T20:00:00+07:00')],
    args: ARGS,
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /UNVERIFIED→block/);
});

test('reviewer hợp lệ nhưng không phải người viết code: QA review cho Engineer vẫn qua', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')],
    args: ARGS,
    assignee: ENGINEER,
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.match(run.stdout, new RegExp(`người viết code.*${ENGINEER}`));
});

test('--code-author bổ sung người viết code ngoài assignee', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', STRANGER, '2026-12-09T20:00:00+07:00')],
    args: [...ARGS, '--reviewer', STRANGER, '--code-author', STRANGER],
    assignee: null,
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /SELF_REVIEW→block/);
});

test('thiếu --reviewer → exit 2 (cấu hình sai), không đọc, không ghi', () => {
  const run = runGate({ comments: [], args: ['done', '--issue', ISSUE, '--head', HEAD] });
  assert.equal(run.code, 2);
  assert.equal(run.argv.length, 0);
  assert.match(run.stderr, /--reviewer/);
});

test('status khác `done` bị từ chối (cổng này chỉ nghiệm thu) → exit 2', () => {
  const run = runGate({ comments: [], args: ['in_review', '--issue', ISSUE, '--reviewer', QA, '--head', HEAD] });
  assert.equal(run.code, 2);
  assert.equal(run.argv.length, 0);
  assert.match(run.stderr, /status không hợp lệ/);
});

test('không có --head và không ở git repo → exit 2, không ghi', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')],
    args: ['done', '--issue', ISSUE, '--reviewer', QA],
  });
  assert.equal(run.code, 2);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /git rev-parse HEAD/);
});

test('không có --head thì dùng `git rev-parse HEAD` của nhánh task', (t) => {
  const git = spawnSync('git', ['--version'], { encoding: 'utf8' });
  if (git.status !== 0) return t.skip('không có git');

  const repo = mkdtempSync(join(tmpdir(), 'review-gate-repo-'));
  const env = { ...process.env, GIT_AUTHOR_NAME: 't', GIT_AUTHOR_EMAIL: 't@example.com', GIT_COMMITTER_NAME: 't', GIT_COMMITTER_EMAIL: 't@example.com' };
  spawnSync('git', ['init', '-q'], { cwd: repo, env });
  writeFileSync(join(repo, 'f.txt'), 'x');
  spawnSync('git', ['add', '.'], { cwd: repo, env });
  const commit = spawnSync('git', ['commit', '-q', '-m', 'init'], { cwd: repo, env });
  assert.equal(commit.status, 0, commit.stderr);
  const head = spawnSync('git', ['rev-parse', 'HEAD'], { cwd: repo, encoding: 'utf8' }).stdout.trim();

  const run = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00', head)],
    args: ['done', '--issue', ISSUE, '--reviewer', QA],
    cwd: repo,
  });
  rmSync(repo, { recursive: true, force: true });

  assert.equal(run.code, 0, run.stderr);
  assert.match(run.stdout, new RegExp(`head đang xét: ${head} \\(nguồn: git rev-parse HEAD\\)`));
  assert.equal(run.statusCalls.length, 1);
});

test('đọc comment lỗi / JSON hỏng / đọc issue lỗi → exit 2, không ghi', () => {
  const listFail = runGate({ comments: [], args: ARGS, listExit: 3 });
  assert.equal(listFail.code, 2);
  assert.equal(listFail.statusCalls.length, 0);

  const getFail = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')],
    args: ARGS,
    getExit: 4,
  });
  assert.equal(getFail.code, 2);
  assert.equal(getFail.statusCalls.length, 0);
});

test('platform từ chối ghi → exit 2, thử đúng một lần, in nguyên văn lỗi', () => {
  const run = runGate({
    comments: [verdict('QA', 'PASS', QA, '2026-12-09T20:00:00+07:00')],
    args: ARGS,
    statusExit: 1,
    statusStderr: 'Request conflict: workflow_step_moved (run remains bound to in_review)',
  });
  assert.equal(run.code, 2);
  assert.equal(run.statusCalls.length, 1, 'không được retry');
  assert.match(run.stderr, /Request conflict: workflow_step_moved/);
});

test('script không chứa secret và không phụ thuộc package ngoài', () => {
  const source = readFileSync(SCRIPT, 'utf8');
  const shapes = ['sk' + '-[A-Za-z0-9]{20,}', 'gh' + 'p_', 'AK' + 'IA', 'PRIVATE' + ' KEY'];
  for (const shape of shapes) {
    assert.doesNotMatch(source, new RegExp(shape), `script chứa hình dạng credential: ${shape}`);
  }
  const imports = [...source.matchAll(/from\s+'([^']+)'/g)].map((m) => m[1]);
  for (const specifier of imports) {
    assert.ok(specifier.startsWith('node:') || specifier.startsWith('./'), `import lạ: ${specifier}`);
  }
  assert.ok(existsSync(join(HERE, 'lib', 'issue-gate.mjs')));
});
