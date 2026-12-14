/**
 * Tests for `scripts/issue-gate.mjs` (HYP-376, CI gate HYP-465). No dependency,
 * no network, no real `multica`/`gh` call: both CLIs are bash shims on PATH that
 * record their argv and reply from fixture files.
 *
 *   node --test scripts/
 *
 * Two halves, matching how the gate can fail:
 *   1. the pure decision functions — which comment counts as the nearest verdict,
 *      who is allowed to write one, and what a `statusCheckRollup` means
 *      (`scripts/lib/issue-ci.mjs`);
 *   2. the process — exit codes, and the invariant that a blocked run never
 *      calls `multica issue status` (AC-2), plus exactly one write attempt when
 *      the platform refuses (no retry, exit 2).
 *
 * The CI half exists because of HYP-464: the gate wrote `done` at 00:34:55 while
 * PR #59's `fmt + clippy + test` job was still running, and that job died at
 * 00:35:56 with `error[E0599]`. Verdict QA and verdict CTO were both PASS — both
 * only ever compiled with the local toolchain. The regression case below is that
 * exact state: correct verdict, correct head, one red check.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, writeFileSync, readFileSync, existsSync, rmSync, chmodSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

import { REVIEWERS, QA_AGENT_ID, decide, parseVerdicts } from './lib/issue-gate.mjs';
import {
  collectPrCandidates,
  decideCi,
  findPrForHead,
  parseHeadSha,
  parsePrRef,
  resolveHeadSha,
  summarizeRollup,
} from './lib/issue-ci.mjs';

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
 * A shim `gh`: only `gh pr view <n>` is expected, and it replies from a fixture.
 * Fixture của từng PR nằm ở `$GATE_TEST_PR_DIR/<n>.json`; số không có file riêng
 * thì dùng `$GATE_TEST_PR_FILE`. `gh` argv is recorded with a `gh ` prefix so
 * assertions about `multica` calls keep reading the same way.
 */
const GH_SHIM = `#!/usr/bin/env bash
set -u
printf 'gh %s\\n' "$*" >> "$GATE_TEST_RECORD"
if [ "\${1:-} \${2:-}" = "pr view" ]; then
  num="\${3:-}"
  if [ -n "\${GATE_TEST_PR_DIR:-}" ] && [ -f "$GATE_TEST_PR_DIR/$num.json" ]; then
    cat "$GATE_TEST_PR_DIR/$num.json"
  elif [ -n "\${GATE_TEST_PR_FILE:-}" ]; then
    cat "$GATE_TEST_PR_FILE"
  else
    printf '[]\\n'
  fi
  if [ -n "\${GATE_TEST_GH_STDERR:-}" ]; then printf '%s\\n' "$GATE_TEST_GH_STDERR" >&2; fi
  exit "\${GATE_TEST_GH_EXIT:-0}"
fi
printf 'unexpected gh command: %s\\n' "$*" >&2
exit 64
`;

/** Link PR mà comment bàn giao nêu — nguồn dò PR của cổng. */
const PR_URL = 'https://github.com/MaoBui2907/llm-router-rs/pull/59';

/** Head mà verdict/PR fixture dùng chung — SHA thật của HYP-464 (PR #59). */
const HEAD = '0f51ce00a3f8aa09c0211907701f5de49ada5315';

/**
 * Một PR xanh trên `head`. Mặc định của mọi scenario: các test cũ mô tả luật
 * verdict, không mô tả CI, nên chúng phải chạy trên một PR xanh bình thường.
 * @param {string} head
 */
function greenPr(head = HEAD) {
  return [
    {
      number: 59,
      headRefOid: head,
      state: 'OPEN',
      mergeStateStatus: 'CLEAN',
      url: 'https://github.com/MaoBui2907/llm-router-rs/pull/59',
      statusCheckRollup: [
        { __typename: 'CheckRun', name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'SUCCESS' },
        {
          __typename: 'CheckRun',
          name: 'workflows (actionlint + compose config + image tags)',
          status: 'COMPLETED',
          conclusion: 'SUCCESS',
        },
        { __typename: 'StatusContext', context: 'issue-gate (node --test)', state: 'SUCCESS' },
      ],
    },
  ];
}

/**
 * Run the gate with the shims as its CLIs.
 *
 * @param {{comments?: unknown[], args: string[], statusExit?: number, statusStderr?: string,
 *          listExit?: number, useEnvCliPath?: boolean, prs?: unknown[]|null,
 *          rawPrFixture?: string, ghExit?: number, ghStderr?: string}} scenario
 */
function runGate(scenario) {
  const dir = mkdtempSync(join(tmpdir(), 'issue-gate-test-'));
  const bin = join(dir, 'bin');
  mkdirSync(bin);
  const shim = join(bin, 'multica');
  writeFileSync(shim, SHIM);
  chmodSync(shim, 0o755);
  const ghShim = join(bin, 'gh');
  writeFileSync(ghShim, GH_SHIM);
  chmodSync(ghShim, 0o755);

  const record = join(dir, 'argv.log');
  const commentsFile = join(dir, 'comments.json');
  writeFileSync(record, '');
  writeFileSync(commentsFile, JSON.stringify(scenario.comments ?? []));
  const prDir = join(dir, 'prs');
  mkdirSync(prDir);
  const prs = scenario.prs ?? greenPr();
  prs.forEach((pr) => {
    writeFileSync(join(prDir, `${pr.number}.json`), JSON.stringify(pr));
  });
  const defaultPrFile = join(dir, 'pr-default.json');
  writeFileSync(defaultPrFile, scenario.rawPrFixture ?? JSON.stringify(prs[0] ?? {}));

  const env = { ...process.env };
  delete env.MULTICA_CLI_PATH;
  delete env.ISSUE_GATE_GH;
  env.PATH = `${bin}:${env.PATH}`;
  env.GATE_TEST_RECORD = record;
  env.GATE_TEST_COMMENTS = commentsFile;
  env.GATE_TEST_PR_DIR = prDir;
  env.GATE_TEST_PR_FILE = defaultPrFile;
  env.GATE_TEST_STATUS_EXIT = String(scenario.statusExit ?? 0);
  env.GATE_TEST_STATUS_STDERR = scenario.statusStderr ?? '';
  env.GATE_TEST_LIST_EXIT = String(scenario.listExit ?? 0);
  env.GATE_TEST_GH_EXIT = String(scenario.ghExit ?? 0);
  env.GATE_TEST_GH_STDERR = scenario.ghStderr ?? '';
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
    ghCalls: argv.filter((line) => line.startsWith('gh ')),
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
  comment(
    `## Bàn giao — head ${HEAD}\n\nPR: ${PR_URL}`,
    ENGINEER,
    '2026-12-04T08:00:00+07:00',
  ),
  comment(`## Duyệt CTO — PASS\n\n**Head SHA: \`${HEAD}\`**`, CTO, '2026-12-04T09:00:00+07:00'),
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
  assert.match(run.stdout, /CI→GREEN/, run.stdout);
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
  const fixture = [
    comment(
      `## QA — PASS\n\n**Head SHA: \`${HEAD}\`**\n\nPR: ${PR_URL}`,
      QA_AGENT_ID,
      '2026-12-04T09:00:00+07:00',
    ),
  ];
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
      comment(
        `## Duyệt CTO — PASS\n\n**Head SHA: \`${HEAD}\`**\n\nPR: ${PR_URL}`,
        CTO,
        '2026-12-04T11:00:00+07:00',
        'cto-1',
      ),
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

// ------------------------------------------------- CI gate, pure logic (HYP-465)

/** PR xanh với rollup/field tuỳ ý — dựng fixture ở một chỗ. */
function prWith(rollup, overrides = {}) {
  const [pr] = greenPr(overrides.headRefOid ?? HEAD);
  return [{ ...pr, ...overrides, statusCheckRollup: rollup }];
}

test('parseHeadSha: nhận đúng các dạng đã có trong issue thật', () => {
  const cases = [
    [`**Head SHA: \`${HEAD}\`**`, HEAD],
    [`Head SHA: ${HEAD}`, HEAD],
    [`\`Head SHA:\` \`${HEAD}\``, HEAD],
    [`**Head SHA:** ${HEAD.toUpperCase()}`, HEAD],
    ['Head SHA: `0f51ce0`', '0f51ce0'],
  ];
  for (const [body, expected] of cases) {
    assert.equal(parseHeadSha(body), expected, body);
  }
  // Không có head, hoặc quá ngắn để so được ⇒ null (không đoán bừa).
  for (const body of ['## Duyệt CTO — PASS', 'head: abc', 'Head SHA: 0f51ce', '']) {
    assert.equal(parseHeadSha(body), null, body);
  }
  assert.equal(parseHeadSha(undefined), null);
});

test('summarizeRollup: FAILURE/TIMED_OUT/CANCELLED/ERROR là đỏ, chưa xong là vàng', () => {
  const rollup = [
    { name: 'green', status: 'COMPLETED', conclusion: 'SUCCESS' },
    { name: 'skipped', status: 'COMPLETED', conclusion: 'SKIPPED' },
    { name: 'red', status: 'COMPLETED', conclusion: 'FAILURE' },
    { name: 'timeout', status: 'COMPLETED', conclusion: 'TIMED_OUT' },
    { name: 'cancelled', status: 'COMPLETED', conclusion: 'CANCELLED' },
    { name: 'legacy', state: 'ERROR' },
    { name: 'running', status: 'IN_PROGRESS', conclusion: null },
    { name: 'queued', status: 'QUEUED', conclusion: null },
    { name: 'expected', state: 'PENDING' },
    { name: 'done-no-conclusion', status: 'COMPLETED', conclusion: null },
  ];
  const summary = summarizeRollup(rollup);
  assert.equal(summary.total, 10);
  assert.deepEqual(summary.failing.sort(), ['cancelled', 'legacy', 'red', 'timeout']);
  assert.deepEqual(summary.passing.sort(), ['green', 'skipped']);
  assert.deepEqual(summary.pending.sort(), ['done-no-conclusion', 'expected', 'queued', 'running']);
  assert.deepEqual(summarizeRollup(null), { total: 0, passing: [], failing: [], pending: [] });
});

test('findPrForHead: so khớp headRefOid, ưu tiên PR đang mở', () => {
  const prs = [
    { number: 1, headRefOid: 'aaa', state: 'CLOSED' },
    { number: 7, headRefOid: HEAD, state: 'OPEN' },
    { number: 9, headRefOid: HEAD, state: 'MERGED' },
  ];
  assert.equal(findPrForHead(prs, HEAD).number, 7, 'OPEN thắng MERGED/CLOSED');
  assert.equal(findPrForHead(prs, '0f51ce0').number, 7, 'SHA ngắn so theo tiền tố');
  assert.equal(findPrForHead(prs, 'deadbee'), null);
  assert.equal(findPrForHead(null, HEAD), null);
});

test('decideCi: --no-ci là allow có cảnh báo; không tìm thấy PR là block', () => {
  const skipped = decideCi({ headSha: HEAD, prs: [], noCi: true });
  assert.equal(skipped.outcome, 'allow');
  assert.equal(skipped.code, 'SKIPPED');
  assert.match(skipped.note, /--no-ci/);

  const noPr = decideCi({ headSha: HEAD, prs: greenPr('ffffffffffffffffffffffffffffffffffffffff') });
  assert.equal(noPr.outcome, 'block');
  assert.equal(noPr.code, 'NO_PR');
  assert.match(noPr.reason, /không tìm thấy PR/);
});

test('collectPrCandidates: mới nhất trước, khử trùng lặp, bỏ link không phải PR', () => {
  const comments = [
    comment('xem https://github.com/o/r/pull/7', ENGINEER, '2026-12-04T08:00:00+07:00', 'old'),
    comment(
      'PR: https://github.com/o/r/pull/9 và lần nữa https://github.com/o/r/pull/9\n' +
        'issue: https://github.com/o/r/issues/9 — không phải PR',
      ENGINEER,
      '2026-12-04T09:00:00+07:00',
      'new',
    ),
  ];
  const candidates = collectPrCandidates(comments);
  assert.deepEqual(
    candidates.map((c) => `${c.number}:${c.owner}/${c.repo}:${c.commentId}`),
    ['9:o/r:new', '7:o/r:old'],
  );
  assert.ok(candidates.every((c) => c.from === 'comment'));
  assert.deepEqual(collectPrCandidates(null), []);
});

test('collectPrCandidates: --pr thắng và bỏ hẳn bước dò', () => {
  const comments = [comment('PR: https://github.com/o/r/pull/9', ENGINEER, '2026-12-04T09:00:00+07:00')];
  const pinned = collectPrCandidates(comments, { prOverride: { number: 4, owner: 'o', repo: 'r', url: null } });
  assert.equal(pinned.length, 1);
  assert.equal(pinned[0].number, 4);
  assert.equal(pinned[0].from, 'flag');
});

test('parsePrRef: số trần, số có #, và URL; còn lại là lỗi rõ ràng', () => {
  assert.deepEqual(parsePrRef('59'), { number: 59, owner: null, repo: null, url: null });
  assert.deepEqual(parsePrRef('#59'), { number: 59, owner: null, repo: null, url: null });
  assert.deepEqual(parsePrRef('https://github.com/MaoBui2907/llm-router-rs/pull/59'), {
    number: 59,
    owner: 'MaoBui2907',
    repo: 'llm-router-rs',
    url: 'https://github.com/MaoBui2907/llm-router-rs/pull/59',
  });
  assert.throws(() => parsePrRef('abc'), /--pr không hợp lệ/);
  assert.throws(() => parsePrRef(''), /--pr cần/);
});

test('decideCi: không có link PR nào là NO_PR_LINK, không phải NO_PR', () => {
  const decision = decideCi({ headSha: HEAD, prs: [], noPrLink: true });
  assert.equal(decision.outcome, 'block');
  assert.equal(decision.code, 'NO_PR_LINK');
  assert.match(decision.reason, /--pr <n\|url>/);
});

test('decideCi: NO_PR nêu các PR đã kiểm và head của chúng', () => {
  const decision = decideCi({
    headSha: HEAD,
    prs: greenPr('a'.repeat(40)),
    checkedPrs: greenPr('a'.repeat(40)),
  });
  assert.equal(decision.code, 'NO_PR');
  assert.match(decision.reason, /đã kiểm 1 PR: #59 head a{40}/);
  assert.match(decision.reason, new RegExp(HEAD));
});

test('decideCi: DIRTY không chặn, chỉ được báo trong note', () => {
  const [pr] = greenPr();
  const decision = decideCi({ headSha: HEAD, prs: [{ ...pr, mergeStateStatus: 'DIRTY' }] });
  assert.equal(decision.outcome, 'allow');
  assert.equal(decision.code, 'GREEN');
  assert.match(decision.note, /mergeStateStatus: DIRTY — chỉ báo, không chặn/);
});

test('resolveHeadSha: chỉ dùng `Head SHA:` của chính verdict, KHÔNG rơi về comment bàn giao (D1)', () => {
  const comments = [
    comment(`## Bàn giao\n\n**Head SHA: \`${HEAD}\`**`, ENGINEER, '2026-12-04T08:00:00+07:00', 'handoff'),
    comment('## Duyệt CTO — PASS', CTO, '2026-12-04T09:00:00+07:00', 'cto'),
  ];
  const verdict = decide(comments).latest;
  // Verdict không ghi head ⇒ không có head. Trước vòng sửa D1 chỗ này trả về
  // head của comment handoff (`source: 'comment'`), tức verdict mượn head.
  assert.deepEqual(resolveHeadSha(verdict), { sha: null, source: 'none', commentId: null });

  const pinned = resolveHeadSha({
    commentId: 'cto',
    headSha: 'a'.repeat(40),
  });
  assert.equal(pinned.sha, 'a'.repeat(40));
  assert.equal(pinned.source, 'verdict');
  assert.equal(pinned.commentId, 'cto');

  assert.deepEqual(resolveHeadSha(null), { sha: null, source: 'none', commentId: null });
});

// --------------------------------------------- CI gate, through the CLI (HYP-465)

// Sự cố thật HYP-464: verdict QA + CTO đều PASS đúng head `0f51ce0`, gate ghi
// `done` lúc 00:34:55, job `fmt + clippy + test` chết lúc 00:35:56 với E0599.
// Đây chính là trạng thái đó — head khớp, verdict hợp lệ, **một check đỏ**.
test('HYP-464 hồi quy: verdict PASS đúng head + một check FAILURE ⇒ exit 1, không ghi done', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    prs: prWith([
      { name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'FAILURE' },
      { name: 'workflows', status: 'COMPLETED', conclusion: 'SUCCESS' },
    ]),
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1, run.stderr);
  assert.equal(run.statusCalls.length, 0, `đã ghi trạng thái: ${run.statusCalls.join(' | ')}`);
  assert.match(run.stdout, /CI→RED/);
  assert.match(run.stderr, /fmt \+ clippy \+ test/);
  assert.match(run.stderr, /check đỏ/);
});

test('CI chưa có kết quả: check đang chạy ⇒ exit 1, không ghi', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    prs: prWith([{ name: 'fmt + clippy + test', status: 'IN_PROGRESS', conclusion: null }]),
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /CI→PENDING/);
  assert.match(run.stderr, /chưa xong/);
});

test('CI chưa có kết quả: rollup rỗng ⇒ exit 1, không ghi', () => {
  const run = runGate({ comments: PASS_FIXTURE, prs: prWith([]), args: ['done', '--issue', ISSUE] });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /CI→NO_CHECKS/);
  assert.match(run.stderr, /chưa có check nào/);
});

test('PR head lệch `Head SHA:` của verdict ⇒ exit 1, stderr in cả hai SHA, không ghi', () => {
  const movedHead = 'af2a8873e29e340b2188bb73e6f27311cdce5a6a';
  const run = runGate({ comments: PASS_FIXTURE, prs: greenPr(movedHead), args: ['done', '--issue', ISSUE] });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /CI→NO_PR/);
  assert.match(run.stderr, new RegExp(HEAD));
  assert.match(run.stderr, new RegExp(movedHead), 'stderr phải in cả head PR đã kiểm');
});

test('`mergeStateStatus: DIRTY` chỉ được báo, không chặn done (quyết định plan HYP-465)', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    prs: prWith([{ name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'SUCCESS' }], {
      mergeStateStatus: 'DIRTY',
    }),
    args: ['done', '--issue', ISSUE, '--dry-run'],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 0, '--dry-run không ghi');
  assert.match(run.stdout, /CI→GREEN/);
  assert.match(run.stdout, /mergeStateStatus: DIRTY — chỉ báo, không chặn/);
});

test('AC-8: QA PASS + --allow-qa nhưng CI đỏ ⇒ exit 1, không ghi done', () => {
  const run = runGate({
    comments: [
      comment(
        `## QA — PASS\n\n**Head SHA: \`${HEAD}\`**\n\nPR: ${PR_URL}`,
        QA_AGENT_ID,
        '2026-12-04T09:00:00+07:00',
      ),
    ],
    prs: prWith([{ name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'FAILURE' }]),
    args: ['done', '--issue', ISSUE, '--allow-qa'],
  });
  assert.equal(run.code, 1, run.stderr);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /CI→RED/);
});

test('AC-8: StatusContext `state: ERROR` trong rollup ⇒ exit 1, không ghi', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    prs: prWith([
      { name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'SUCCESS' },
      { context: 'ci/legacy', state: 'ERROR' },
    ]),
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1, run.stderr);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /CI→RED/);
  assert.match(run.stderr, /ci\/legacy/);
});

test('head khớp + mọi check xanh ⇒ exit 0, ghi done đúng một lần', () => {
  const run = runGate({ comments: PASS_FIXTURE, args: ['done', '--issue', ISSUE] });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.equal(run.statusCalls[0], `issue status ${ISSUE} done --output json`);
  assert.match(run.stdout, /CI→GREEN/);
  assert.match(run.stdout, /3 xanh, 0 đỏ, 0 chưa xong/);
  assert.equal(run.ghCalls.length, 1, run.ghCalls.join(' | '));
  assert.match(run.ghCalls[0], /^gh pr view 59 --json /);
  assert.match(run.ghCalls[0], /--repo MaoBui2907\/llm-router-rs/, 'repo phải lấy từ URL PR, không từ cwd');
});

test('`--no-ci` bỏ qua CI (repo không có CI/PR), in cảnh báo, không gọi gh', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    prs: prWith([{ name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'FAILURE' }]),
    args: ['done', '--issue', ISSUE, '--no-ci'],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.equal(run.ghCalls.length, 0, '--no-ci không được đọc PR');
  assert.match(run.stdout, /CI→SKIPPED/);
  assert.match(run.stderr, /cảnh báo: --no-ci/);
});

test('`--no-ci` KHÔNG làm yếu luật verdict: verdict FAIL + --no-ci vẫn exit 1, không ghi (D2)', () => {
  const run = runGate({
    comments: FAIL_FIXTURE,
    prs: prWith([{ name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'FAILURE' }]),
    args: ['done', '--issue', ISSUE, '--no-ci'],
  });
  assert.equal(run.code, 1, run.stderr);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /FAIL→block/);
  assert.equal(run.ghCalls.length, 0, '--no-ci không được đọc PR');
});

test('`in_review` không cần CI: CI đỏ vẫn bàn giao được, và không gọi gh', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    prs: prWith([{ name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'FAILURE' }]),
    args: ['in_review', '--issue', ISSUE],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.equal(run.ghCalls.length, 0);
  assert.match(run.stdout, /CI→SKIPPED/);
});

test('`in_progress` (gửi trả để sửa) không cần CI và không gọi gh (D3)', () => {
  const run = runGate({
    comments: FAIL_FIXTURE,
    prs: prWith([{ name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'FAILURE' }]),
    args: ['in_progress', '--issue', ISSUE],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.equal(run.statusCalls[0], `issue status ${ISSUE} in_progress --output json`);
  assert.equal(run.ghCalls.length, 0, 'in_progress không được gọi gh');
  assert.match(run.stdout, /CI→SKIPPED/);
});

test('`--require-verdict` áp luật CI cho cả status khác done', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    prs: prWith([{ name: 'fmt + clippy + test', status: 'COMPLETED', conclusion: 'FAILURE' }]),
    args: ['in_review', '--issue', ISSUE, '--require-verdict'],
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /CI→RED/);
});

test('`Head SHA` ngắn trong verdict vẫn khớp headRefOid đầy đủ', () => {
  const run = runGate({
    comments: [
      comment(`## Bàn giao\n\nPR: ${PR_URL}`, ENGINEER, '2026-12-04T08:00:00+07:00'),
      comment('## Duyệt CTO — PASS\n\nHead SHA: `0f51ce0`', CTO, '2026-12-04T09:00:00+07:00'),
    ],
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.match(run.stdout, /CI→GREEN/);
});

test('D1 (QA FAIL vòng 1): verdict PASS không ghi Head SHA ⇒ NO_HEAD, exit 1, không ghi, không gọi gh', () => {
  // Đúng ca D1: verdict PASS hợp lệ, comment bàn giao có head + link PR, PR đó
  // xanh và head khớp — nhưng verdict KHÔNG ghim head. Trước vòng sửa, cổng mượn
  // head của comment bàn giao rồi ghi `done` (exit 0). Giờ phải từ chối.
  const run = runGate({
    comments: [
      comment(
        `## Bàn giao\n\n**Head SHA: \`${HEAD}\`**\n\nPR: ${PR_URL}`,
        ENGINEER,
        '2026-12-04T08:00:00+07:00',
        'handoff',
      ),
      comment('## Duyệt CTO — PASS', CTO, '2026-12-04T09:00:00+07:00', 'cto-1'),
    ],
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1, run.stderr);
  assert.equal(run.statusCalls.length, 0, `đã ghi trạng thái: ${run.statusCalls.join(' | ')}`);
  assert.equal(run.ghCalls.length, 0, `không được gọi gh: ${run.ghCalls.join(' | ')}`);
  assert.match(run.stdout, /CI→NO_HEAD/);
  assert.match(run.stderr, /Head SHA/);
  assert.match(run.stderr, /--no-ci/);
  assert.doesNotMatch(run.stdout, /Head SHA lấy từ comment/, 'không còn fallback để in nguồn');
});

test('không có Head SHA ở đâu ⇒ exit 1, chỉ đúng cách sửa', () => {
  const run = runGate({
    comments: [
      comment('## Bàn giao — không có head', ENGINEER, '2026-12-04T08:00:00+07:00'),
      comment('## Duyệt CTO — PASS', CTO, '2026-12-04T09:00:00+07:00'),
    ],
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stdout, /CI→NO_HEAD/);
  assert.match(run.stderr, /Head SHA/);
  assert.match(run.stderr, /--no-ci/);
});

test('`gh` lỗi (chưa đăng nhập/không có mạng) ⇒ exit 1, không ghi trạng thái, chỉ --no-ci', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    args: ['done', '--issue', ISSUE],
    ghExit: 1,
    ghStderr: 'gh: not logged in',
  });
  assert.equal(run.code, 1, run.stderr);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /gh: not logged in/);
  assert.match(run.stderr, /--no-ci/);
});

test('`gh pr view` trả JSON hỏng ⇒ exit 2, không ghi', () => {
  const run = runGate({
    comments: PASS_FIXTURE,
    args: ['done', '--issue', ISSUE],
    prs: [],
    rawPrFixture: 'not json',
  });
  assert.equal(run.code, 2, run.stderr);
  assert.equal(run.statusCalls.length, 0);
  assert.match(run.stderr, /không phải JSON/);
});

test('comment không nêu PR nào ⇒ exit 1 (NO_PR_LINK), không gọi gh', () => {
  const run = runGate({
    comments: [
      comment(`## Bàn giao — head ${HEAD}`, ENGINEER, '2026-12-04T08:00:00+07:00'),
      comment(`## Duyệt CTO — PASS\n\n**Head SHA: \`${HEAD}\`**`, CTO, '2026-12-04T09:00:00+07:00'),
    ],
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 1);
  assert.equal(run.statusCalls.length, 0);
  assert.equal(run.ghCalls.length, 0, 'chưa có PR để đọc thì không gọi gh');
  assert.match(run.stdout, /CI→NO_PR_LINK/);
  assert.match(run.stderr, /--pr <n\|url>/);
});

test('`--pr <n>` chỉ đúng PR cần kiểm, bỏ qua các link khác trong comment', () => {
  const otherPr = {
    number: 42,
    headRefOid: 'f'.repeat(40),
    state: 'CLOSED',
    mergeStateStatus: 'UNKNOWN',
    url: 'https://github.com/MaoBui2907/llm-router-rs/pull/42',
    statusCheckRollup: [{ name: 'cũ', status: 'COMPLETED', conclusion: 'FAILURE' }],
  };
  const run = runGate({
    comments: [
      comment(
        `## Bàn giao — head ${HEAD}\n\nPR: ${otherPr.url}\nPR chính: ${PR_URL}`,
        ENGINEER,
        '2026-12-04T08:00:00+07:00',
      ),
      comment(`## Duyệt CTO — PASS\n\n**Head SHA: \`${HEAD}\`**`, CTO, '2026-12-04T09:00:00+07:00'),
    ],
    prs: [...greenPr(), otherPr],
    args: ['done', '--issue', ISSUE, '--pr', '59'],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.statusCalls.length, 1);
  assert.deepEqual(run.ghCalls.map((line) => line.split(' ')[3]), ['59'], run.ghCalls.join(' | '));
});

test('`--pr <url>` lấy đúng repo từ URL, kể cả khi comment không nêu PR', () => {
  const run = runGate({
    comments: [
      comment(`## Bàn giao — head ${HEAD}`, ENGINEER, '2026-12-04T08:00:00+07:00'),
      comment(`## Duyệt CTO — PASS\n\n**Head SHA: \`${HEAD}\`**`, CTO, '2026-12-04T09:00:00+07:00'),
    ],
    args: ['done', '--issue', ISSUE, '--pr', PR_URL, '--dry-run'],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.ghCalls.length, 1);
  assert.match(run.ghCalls[0], /--repo MaoBui2907\/llm-router-rs/);
});

test('nhiều PR trong comment: kiểm tối đa 5 PR, PR khớp head vẫn thắng', () => {
  const decoys = Array.from({ length: 7 }, (_, index) => ({
    number: 100 + index,
    headRefOid: String(index + 1).repeat(40).slice(0, 40),
    state: 'OPEN',
    mergeStateStatus: 'CLEAN',
    url: `https://github.com/MaoBui2907/llm-router-rs/pull/${100 + index}`,
    statusCheckRollup: [{ name: 'x', status: 'COMPLETED', conclusion: 'SUCCESS' }],
  }));
  const links = [PR_URL, ...decoys.map((pr) => pr.url)].join('\n');
  const run = runGate({
    comments: [
      comment(`## Bàn giao — head ${HEAD}\n\n${links}`, ENGINEER, '2026-12-04T08:00:00+07:00'),
      comment(`## Duyệt CTO — PASS\n\n**Head SHA: \`${HEAD}\`**`, CTO, '2026-12-04T09:00:00+07:00'),
    ],
    prs: [...greenPr(), ...decoys],
    args: ['done', '--issue', ISSUE],
  });
  assert.equal(run.code, 0, run.stderr);
  assert.equal(run.ghCalls.length, 5, `đọc quá 5 PR: ${run.ghCalls.join(' | ')}`);
  assert.match(run.stdout, /chỉ đọc 5\/8 PR/);
});
