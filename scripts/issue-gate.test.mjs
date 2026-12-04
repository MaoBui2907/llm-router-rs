/**
 * Tests for `scripts/issue-gate.mjs` (HYP-376). No dependency, no network, no
 * real `multica` call: the CLI is a bash shim on PATH that records its argv and
 * replies from a fixture file.
 *
 *   node --test scripts/
 *
 * Two halves, matching how the gate can fail:
 *   1. the pure decision function — which comment counts as the nearest verdict,
 *      and who is allowed to write one;
 *   2. the process — exit codes, and the invariant that a blocked run never
 *      calls `multica issue status` (AC-2), plus exactly one write attempt when
 *      the platform refuses (no retry, exit 2).
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync, chmodSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { REVIEWERS, QA_AGENT_ID, decide, parseVerdicts } from './lib/issue-gate.mjs';

const HERE = dirname(fileURLToPath(import.meta.url));
const SCRIPT = join(HERE, 'issue-gate.mjs');

const CTO = REVIEWERS.cto;
const CEO = REVIEWERS.ceo;
const ENGINEER = '377b6e0a-63c4-4f0b-affc-6ea1a0e8b547';
const MEMBER = '5d257457-3d25-48ab-897d-2886c54dabe0';
const ISSUE = '01a23ffb-c89d-7176-883f-f486d1406488';

/** @param {string} body @param {string} authorId @param {string} createdAt */
function comment(body, authorId, createdAt, id = `c-${createdAt}`) {
  return { id, author_id: authorId, author_type: 'agent', content: body, created_at: createdAt };
}

/** A shim `multica` on PATH: records argv, replies from fixtures. */
const SHIM = `#!/usr/bin/env bash
set -u
printf '%s\\n' "$*" >> "$GATE_TEST_RECORD"
if [ "\${1:-} \${2:-}" = "issue comment" ]; then
  cat "$GATE_TEST_COMMENTS"
  exit "\${GATE_TEST_LIST_EXIT:-0}"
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
 * Run the gate with the shim as its CLI.
 *
 * @param {{comments?: unknown[], args: string[], statusExit?: number, statusStderr?: string,
 *          listExit?: number, useEnvCliPath?: boolean}} scenario
 */
function runGate(scenario) {
  const dir = mkdtempSync(join(tmpdir(), 'issue-gate-test-'));
  const bin = join(dir, 'bin');
  mkdirSync(bin);
  const shim = join(bin, 'multica');
  writeFileSync(shim, SHIM);
  chmodSync(shim, 0o755);

  const record = join(dir, 'argv.log');
  const commentsFile = join(dir, 'comments.json');
  writeFileSync(record, '');
  writeFileSync(commentsFile, JSON.stringify(scenario.comments ?? []));

  const env = { ...process.env };
  delete env.MULTICA_CLI_PATH;
  env.PATH = `${bin}:${env.PATH}`;
  env.GATE_TEST_RECORD = record;
  env.GATE_TEST_COMMENTS = commentsFile;
  env.GATE_TEST_STATUS_EXIT = String(scenario.statusExit ?? 0);
  env.GATE_TEST_STATUS_STDERR = scenario.statusStderr ?? '';
  env.GATE_TEST_LIST_EXIT = String(scenario.listExit ?? 0);
  // The env-var mode must not fall back to PATH: point it at a path that would
  // fail loudly if the gate ignored it.
  if (scenario.useEnvCliPath) env.MULTICA_CLI_PATH = shim;

  const result = spawnSync(process.execPath, [SCRIPT, ...scenario.args], {
    encoding: 'utf8',
    env,
    cwd: dir,
  });

  const argv = readFileSync(record, 'utf8').split('\n').filter(Boolean);
  rmSync(dir, { recursive: true, force: true });

  return {
    code: result.status,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
    argv,
    listCalls: argv.filter((line) => line.startsWith('issue comment list')),
    statusCalls: argv.filter((line) => line.startsWith('issue status')),
  };
}

// ---------------------------------------------------------------- pure logic

test('verdict gần nhất theo created_at, không theo thứ tự trả về', () => {
  const comments = [
    comment('## Duyệt CTO — PASS', CTO, '2026-12-03T15:51:02+07:00'),
    comment('## Duyệt CTO — FAIL', CTO, '2026-12-03T15:29:27+07:00'),
  ];
  const decision = decide(comments);
  assert.equal(decision.code, 'PASS');
  assert.equal(decision.outcome, 'allow');
  assert.equal(decision.verdicts.length, 2);
});

test('FAIL sau PASS khoá cổng (đúng thứ tự HYP-328 đảo lại)', () => {
  const decision = decide([
    comment('## Duyệt CTO — FAIL', CTO, '2026-12-03T15:29:27+07:00'),
    comment('## Duyệt CTO — PASS', CTO, '2026-12-03T15:51:02+07:00'),
    comment('## Duyệt CTO — FAIL', CTO, '2026-12-03T16:10:00+07:00'),
  ]);
  assert.equal(decision.code, 'FAIL');
  assert.equal(decision.outcome, 'block');
  assert.match(decision.reason, /FAIL/);
});

test('chưa có verdict → NONE, block', () => {
  const decision = decide([comment('## Bàn giao — head abc', ENGINEER, '2026-12-04T08:00:00+07:00')]);
  assert.equal(decision.code, 'NONE');
  assert.equal(decision.outcome, 'block');
});

test('AC-3: PASS do Engineer viết không mở cổng, kể cả khi là verdict gần nhất', () => {
  const decision = decide([
    comment('## Duyệt CTO — FAIL', CTO, '2026-12-04T10:00:00+07:00'),
    comment('## Duyệt CTO — PASS', ENGINEER, '2026-12-04T11:00:00+07:00'),
  ]);
  assert.equal(decision.code, 'UNVERIFIED');
  assert.equal(decision.outcome, 'block');
  assert.match(decision.reason, /không phải của reviewer/);
  assert.match(decision.reason, new RegExp(ENGINEER));
});

test('AC-3: PASS do member (không phải CTO/CEO/QA) viết cũng bị chặn', () => {
  const decision = decide([comment('## Duyệt CTO — PASS', MEMBER, '2026-12-04T11:00:00+07:00')]);
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'UNVERIFIED');
});

test('CEO cũng là reviewer hợp lệ', () => {
  const decision = decide([comment('## Duyệt CTO — PASS', CEO, '2026-12-04T11:00:00+07:00')]);
  assert.equal(decision.outcome, 'allow');
});

test('QA verdict chỉ tính khi --allow-qa, và chỉ cho heading QA', () => {
  const qaPass = [comment('## QA — PASS', QA_AGENT_ID, '2026-12-04T09:00:00+07:00')];
  assert.equal(decide(qaPass).outcome, 'block');
  assert.equal(decide(qaPass).code, 'NONE');
  assert.equal(decide(qaPass, { allowQa: true }).outcome, 'allow');

  const qaForgingCto = [comment('## Duyệt CTO — PASS', QA_AGENT_ID, '2026-12-04T09:00:00+07:00')];
  assert.equal(decide(qaForgingCto, { allowQa: true }).outcome, 'block');
  assert.equal(decide(qaForgingCto, { allowQa: true }).code, 'UNVERIFIED');
});

// --- `ignored` phải là verdict **bị loại**, không phải verdict cuối cùng trong
// danh sách (CTO FAIL vòng 1, HYP-376). Ca QA-trước rồi CTO-sau là ca bình
// thường, và nó từng in ra dòng "bỏ qua" trỏ vào chính verdict đang được dùng.

test('ignored: QA FAIL trước + CTO PASS sau ⇒ ignored là QA FAIL, KHÔNG trùng latest', () => {
  const qaFail = comment('## QA — FAIL', QA_AGENT_ID, '2026-12-04T10:00:00+07:00', 'qa-1');
  const ctoPass = comment('## Duyệt CTO — PASS', CTO, '2026-12-04T11:00:00+07:00', 'cto-1');
  const decision = decide([qaFail, ctoPass]);

  assert.equal(decision.outcome, 'allow');
  assert.equal(decision.code, 'PASS');
  assert.equal(decision.latest.commentId, 'cto-1');
  assert.ok(decision.ignored, 'phải báo verdict bị bỏ qua');
  assert.equal(decision.ignored.commentId, 'qa-1');
  assert.notEqual(decision.ignored.commentId, decision.latest.commentId);
  assert.equal(decision.ignored.verdict, 'FAIL');
});

test('ignored: chỉ có CTO ⇒ null (không có gì bị bỏ qua)', () => {
  const decision = decide([comment('## Duyệt CTO — PASS', CTO, '2026-12-04T11:00:00+07:00')]);
  assert.equal(decision.outcome, 'allow');
  assert.equal(decision.ignored, null);
});

test('ignored: chỉ có QA FAIL ⇒ chặn, ignored là QA FAIL, lý do nêu đúng thiếu --allow-qa', () => {
  const decision = decide([comment('## QA — FAIL', QA_AGENT_ID, '2026-12-04T10:00:00+07:00', 'qa-1')]);
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'NONE');
  assert.equal(decision.ignored.commentId, 'qa-1');
  assert.match(decision.reason, /--allow-qa/);
});

test('ignored: với --allow-qa thì QA được tính ⇒ ignored null', () => {
  const decision = decide(
    [
      comment('## QA — FAIL', QA_AGENT_ID, '2026-12-04T10:00:00+07:00', 'qa-1'),
      comment('## Duyệt CTO — PASS', CTO, '2026-12-04T11:00:00+07:00', 'cto-1'),
    ],
    { allowQa: true },
  );
  assert.equal(decision.outcome, 'allow');
  assert.equal(decision.ignored, null);
  assert.equal(decision.latest.commentId, 'cto-1');
});

test('ignored: lấy verdict bị loại **cuối** khi có nhiều QA verdict', () => {
  const decision = decide([
    comment('## QA — PASS', QA_AGENT_ID, '2026-12-04T09:00:00+07:00', 'qa-1'),
    comment('## QA — FAIL', QA_AGENT_ID, '2026-12-04T10:00:00+07:00', 'qa-2'),
    comment('## Duyệt CTO — PASS', CTO, '2026-12-04T11:00:00+07:00', 'cto-1'),
  ]);
  assert.equal(decision.outcome, 'allow');
  assert.equal(decision.ignored.commentId, 'qa-2');
});

test('QA viết `## Duyệt CTO — FAIL` không chặn CTO PASS sau đó, nhưng tự nó là UNVERIFIED', () => {
  const decision = decide([comment('## Duyệt CTO — FAIL', QA_AGENT_ID, '2026-12-04T09:00:00+07:00')]);
  assert.equal(decision.code, 'UNVERIFIED');
  assert.equal(decision.outcome, 'block');
});

test('heading biến thể vẫn nhận: ###, in đậm, gạch ngang ngắn', () => {
  for (const body of [
    '### Duyệt CTO — PASS',
    '## **Duyệt CTO — PASS**',
    '## Duyệt CTO – PASS',
    '## Duyệt CTO - PASS',
    '## Duyệt  CTO —  PASS',
  ]) {
    assert.equal(decide([comment(body, CTO, '2026-12-04T09:00:00+07:00')]).outcome, 'allow', body);
  }
});

test('nhắc verdict trong thân comment / trích dẫn không bị tính là verdict', () => {
  const body = [
    '## Bàn giao — đã sửa',
    '',
    'Verdict trước đó là:',
    '> ## Duyệt CTO — FAIL',
    '',
    'Theo luật thì `## Duyệt CTO — PASS` mới mở cổng.',
    'Kết luận: PASSED hết.',
  ].join('\n');
  const decision = decide([comment(body, CTO, '2026-12-04T09:00:00+07:00')]);
  assert.equal(decision.code, 'NONE');
  assert.equal(decision.outcome, 'block');
  assert.equal(parseVerdicts([comment(body, CTO, 'x')]).length, 0);
});

test('một comment mang verdict ở dòng thứ 2 vẫn được tính', () => {
  const body = '## Ghi chú\n\n## Duyệt CTO — PASS\n\nChi tiết: …';
  assert.equal(decide([comment(body, CTO, '2026-12-04T09:00:00+07:00')]).outcome, 'allow');
});

test('cùng created_at thì comment sau trong response thắng', () => {
  const t = '2026-12-04T09:00:00+07:00';
  const decision = decide([
    comment('## Duyệt CTO — PASS', CTO, t, 'a'),
    comment('## Duyệt CTO — FAIL', CTO, t, 'b'),
  ]);
  assert.equal(decision.code, 'FAIL');
});

test('input rác không làm crash: null, mảng rỗng, comment thiếu content', () => {
  assert.equal(decide([]).code, 'NONE');
  assert.equal(decide(null).code, 'NONE');
  assert.equal(decide([{ id: 'x' }, null, 42]).code, 'NONE');
});

test('requireVerdict=false: chỉ đổi quyết định, giữ nguyên verdict đọc được', () => {
  const lax = decide(FAIL_FIXTURE, { requireVerdict: false });
  assert.equal(lax.outcome, 'allow');
  assert.equal(lax.code, 'FAIL');
  assert.equal(lax.reason, '');
  assert.match(lax.note, /FAIL/);
  assert.equal(lax.latest.verdict, 'FAIL', 'vẫn phải báo verdict thật, không giấu');
  assert.equal(lax.verdicts.length, 2);
});

// ------------------------------------------------------------------ process

const PASS_FIXTURE = [
  comment('## Bàn giao — head abc', ENGINEER, '2026-12-04T08:00:00+07:00'),
  comment('## Duyệt CTO — PASS', CTO, '2026-12-04T09:00:00+07:00'),
];

const FAIL_FIXTURE = [
  comment('## Bàn giao — head abc', ENGINEER, '2026-12-04T08:00:00+07:00'),
  comment('## Duyệt CTO — PASS', CTO, '2026-12-04T08:30:00+07:00'),
  comment('## Duyệt CTO — FAIL', CTO, '2026-12-04T09:00:00+07:00'),
];

test('status khác `done` không bắt buộc verdict: bàn giao `in_review` chưa có verdict vẫn qua', () => {
  const run = runGate({
    comments: [comment('## Bàn giao — head abc', ENGINEER, '2026-12-04T08:00:00+07:00')],
    args: ['in_review', '--issue', ISSUE],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.equal(run.statusCalls[0], `issue status ${ISSUE} in_review --output json`);
  assert.match(run.stdout, /NONE→allow/);
  assert.match(run.stdout, /status không cần verdict/);
});

test('gửi trả `in_progress` sau FAIL vẫn qua (đường sửa lỗi của workflow)', () => {
  const run = runGate({ comments: FAIL_FIXTURE, args: ['in_progress', '--issue', ISSUE] });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.match(run.stdout, /FAIL→allow/);
});

test('`--require-verdict` áp luật verdict cho mọi status (chặt hơn, không phải mặc định)', () => {
  const run = runGate({
    comments: FAIL_FIXTURE,
    args: ['in_progress', '--issue', ISSUE, '--require-verdict'],
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /verdict gần nhất là FAIL/);
});

test('`done` vẫn là cổng thật: không có --require-verdict thì FAIL vẫn chặn', () => {
  const run = runGate({ comments: FAIL_FIXTURE, args: ['done', '--issue', ISSUE] });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
});

test('AC-1: PASS → exit 0 và gọi `issue status` đúng một lần', () => {
  const run = runGate({ comments: PASS_FIXTURE, args: ['done', '--issue', ISSUE] });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.equal(run.statusCalls[0], `issue status ${ISSUE} done --output json`);
  assert.match(run.stdout, /PASS→allow/);
});

test('AC-1: --dry-run trên PASS → exit 0, không có lệnh ghi nào', () => {
  const run = runGate({ comments: PASS_FIXTURE, args: ['done', '--issue', ISSUE, '--dry-run'] });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /PASS→allow/);
  assert.match(run.stdout, /không ghi trạng thái/);
});

test('AC-2: verdict gần nhất FAIL → exit 1, stderr nêu lý do, KHÔNG gọi lệnh ghi nào', () => {
  const run = runGate({ comments: FAIL_FIXTURE, args: ['done', '--issue', ISSUE] });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0, `đã ghi trạng thái: ${run.statusCalls.join(' | ')}`);
  assert.match(run.stderr, /verdict gần nhất là FAIL/);
  assert.match(run.stdout, /FAIL→block/);
  // Vẫn phải đọc comment để biết là FAIL — im lặng bỏ qua không phải lý do hợp lệ.
  assert.equal(run.listCalls.length, 1);
});

test('AC-2: chưa có verdict → exit 1, không ghi', () => {
  const run = runGate({
    comments: [comment('## Bàn giao — head abc', ENGINEER, '2026-12-04T08:00:00+07:00')],
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /chưa có verdict/);
});

test('AC-3: PASS do Engineer viết → exit 1, "verdict không phải của reviewer", không ghi', () => {
  const run = runGate({
    comments: [comment('## Duyệt CTO — PASS', ENGINEER, '2026-12-04T09:00:00+07:00')],
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /verdict không phải của reviewer/);
});

test('platform từ chối (Request conflict) → exit 2, thử đúng một lần, in nguyên văn lỗi', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    args: ['done', '--issue', ISSUE],
    statusExit: 1,
    statusStderr: 'Request conflict: workflow_step_moved (run remains bound to in_review)',
  });
  assert.equal(run.code, 2);
  assert.equal(run.statusCalls.length, 1, 'không được retry');
  assert.match(run.stderr, /Request conflict: workflow_step_moved/);
  assert.match(run.stdout, /PASS→allow/);
});

test('đọc comment lỗi → exit 2, không ghi', () => {
  const run = runGate({ comments: PASS_FIXTURE, args: ['done', '--issue', ISSUE], listExit: 3 });
  assert.equal(run.code, 2);
  assert.equal(run.statusCalls.length, 0);
});

test('đọc comment trả JSON hỏng → exit 2, không ghi', () => {
  const dir = mkdtempSync(join(tmpdir(), 'issue-gate-bad-'));
  const bin = join(dir, 'bin');
  mkdirSync(bin);
  writeFileSync(join(bin, 'multica'), SHIM);
  chmodSync(join(bin, 'multica'), 0o755);
  const record = join(dir, 'argv.log');
  writeFileSync(record, '');
  const bad = join(dir, 'bad.json');
  writeFileSync(bad, 'not json');
  const env = { ...process.env, PATH: `${bin}:${process.env.PATH}`, GATE_TEST_RECORD: record, GATE_TEST_COMMENTS: bad };
  delete env.MULTICA_CLI_PATH;
  const result = spawnSync(process.execPath, [SCRIPT, 'done', '--issue', ISSUE], { encoding: 'utf8', env });
  const argv = readFileSync(record, 'utf8').split('\n').filter(Boolean);
  rmSync(dir, { recursive: true, force: true });
  assert.equal(result.status, 2);
  assert.equal(argv.filter((line) => line.startsWith('issue status')).length, 0);
  assert.match(result.stderr, /không phải JSON/);
});

test('status không hợp lệ / thiếu --issue → exit 2, không đọc, không ghi', () => {
  const badStatus = runGate({ comments: PASS_FIXTURE, args: ['finished', '--issue', ISSUE] });
  assert.equal(badStatus.code, 2);
  assert.equal(badStatus.argv.length, 0);
  assert.match(badStatus.stderr, /status không hợp lệ/);

  const noIssue = runGate({ comments: PASS_FIXTURE, args: ['done'] });
  assert.equal(noIssue.code, 2);
  assert.equal(noIssue.argv.length, 0);
  assert.match(noIssue.stderr, /--issue/);
});

test('MULTICA_CLI_PATH được ưu tiên hơn `multica` trên PATH', () => {
  // PATH chứa một `multica` khác ghi vào record của chính nó: nếu gate dùng PATH
  // thì file đó có nội dung, còn không thì rỗng.
  const dir = mkdtempSync(join(tmpdir(), 'issue-gate-env-'));
  const bin = join(dir, 'bin');
  mkdirSync(bin);
  const decoyRecord = join(dir, 'decoy.log');
  writeFileSync(decoyRecord, '');
  const decoy = join(bin, 'multica');
  writeFileSync(decoy, `#!/usr/bin/env bash\nprintf 'decoy %s\\n' "$*" >> "${decoyRecord}"\nexit 99\n`);
  chmodSync(decoy, 0o755);

  const real = join(dir, 'real-multica');
  writeFileSync(real, SHIM);
  chmodSync(real, 0o755);
  const record = join(dir, 'argv.log');
  writeFileSync(record, '');
  const comments = join(dir, 'comments.json');
  writeFileSync(comments, JSON.stringify(PASS_FIXTURE));

  const env = {
    ...process.env,
    PATH: `${bin}:${process.env.PATH}`,
    MULTICA_CLI_PATH: real,
    GATE_TEST_RECORD: record,
    GATE_TEST_COMMENTS: comments,
  };
  const result = spawnSync(process.execPath, [SCRIPT, 'in_review', '--issue', ISSUE], { encoding: 'utf8', env });
  const realArgv = readFileSync(record, 'utf8');
  const decoyArgv = readFileSync(decoyRecord, 'utf8');
  rmSync(dir, { recursive: true, force: true });

  assert.equal(result.status, 0, result.stderr);
  assert.equal(decoyArgv, '', 'không được rơi về `multica` trên PATH');
  assert.match(realArgv, new RegExp(`issue status ${ISSUE} in_review`));
});

test('--allow-qa cho phép verdict QA PASS, nhưng QA không tự mở cổng khi thiếu cờ', () => {
  const fixture = [comment('## QA — PASS', QA_AGENT_ID, '2026-12-04T09:00:00+07:00')];
  const without = runGate({ comments: fixture, args: ['done', '--issue', ISSUE] });
  assert.equal(without.code, 1);
  assert.equal(without.statusCalls.length, 0);

  const withFlag = runGate({ comments: fixture, args: ['done', '--issue', ISSUE, '--allow-qa'] });
  assert.equal(withFlag.code, 0, withFlag.stderr);
  assert.equal(withFlag.statusCalls.length, 1);
});

// Ca QA-FAIL-trước-rồi-CTO-PASS-sau ở mức CLI: dòng `bỏ qua` phải trỏ vào QA,
// không được trỏ lại chính verdict CTO đang dùng (CTO FAIL vòng 1 HYP-376).
test('CLI: QA FAIL 10:00 + CTO PASS 11:00 ⇒ “bỏ qua” là QA, verdict dùng là CTO', () => {
  const run = runGate({
    comments: [
      comment('## QA — FAIL', QA_AGENT_ID, '2026-12-04T10:00:00+07:00', 'qa-1'),
      comment('## Duyệt CTO — PASS', CTO, '2026-12-04T11:00:00+07:00', 'cto-1'),
    ],
    args: ['done', '--issue', ISSUE, '--dry-run'],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.match(run.stdout, /PASS→allow/);

  const verdictLine = run.stdout.split('\n').find((line) => line.startsWith('verdict gần nhất:'));
  const ignoredLine = run.stdout.split('\n').find((line) => line.startsWith('bỏ qua:'));
  assert.ok(verdictLine, run.stdout);
  assert.ok(ignoredLine, `thiếu dòng "bỏ qua", stdout:\n${run.stdout}`);
  assert.match(verdictLine, /cto-1/, verdictLine);
  assert.match(ignoredLine, /qa-1/, ignoredLine);
  assert.doesNotMatch(ignoredLine, /cto-1/, `"bỏ qua" trỏ vào chính verdict đang dùng:\n${ignoredLine}`);
});

test('script không chứa secret và không phụ thuộc package ngoài', () => {
  const source = readFileSync(SCRIPT, 'utf8');
  // Ghép chuỗi thay vì viết nguyên hình dạng credential: `ci.yml` job
  // `secret-scan` grep toàn cây cho chính các tiền tố đó.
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
