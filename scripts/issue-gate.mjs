#!/usr/bin/env node
/**
 * Cổng chặn ghi trạng thái issue theo verdict review (HYP-376).
 *
 *   node scripts/issue-gate.mjs <status> --issue <issue-id> [--dry-run] [--allow-qa] [--no-ci]
 *
 * Đọc comment của issue, tìm verdict gần nhất (`## Duyệt CTO — PASS` /
 * `## Duyệt CTO — FAIL`, và `## QA — PASS` / `## QA — FAIL` khi có
 * `--allow-qa`) do CTO hoặc CEO viết, rồi:
 *
 *   - verdict gần nhất là PASS của reviewer  → gọi `multica issue status`
 *     đúng **một** lần, in kết quả, exit 0;
 *   - chưa có verdict / verdict không phải của reviewer / verdict gần nhất là
 *     FAIL → in lý do ra stderr, exit 1, **không** gọi ghi trạng thái;
 *   - platform từ chối lệnh ghi → in nguyên văn lỗi, exit 2, không thử lại.
 *
 * **`done` = PR xanh + head khớp verdict** (HYP-465). Verdict PASS một mình
 * *không* đủ: khi status cần verdict (`done`, hoặc mọi status với
 * `--require-verdict`), gate còn đọc `gh pr list` để lấy `statusCheckRollup`,
 * `headRefOid` và `mergeStateStatus` của PR có head đúng `Head SHA:` mà verdict
 * ghi, và **từ chối** khi có check đỏ, check chưa xong, head chưa có check nào,
 * không tìm thấy PR cho head đó, hoặc PR đang conflict. Lý do: HYP-464 / PR #59
 * được ghi `done` trong lúc job `fmt + clippy + test` còn chạy rồi chết với
 * `error[E0599]` — verdict QA và CTO đều PASS vì cả hai chỉ kiểm bằng toolchain
 * local. `--no-ci` bỏ qua bước này một cách tường minh (repo không có CI/PR) và
 * in cảnh báo; nó không bao giờ là mặc định.
 *
 * `--dry-run` in quyết định và không ghi gì.
 *
 * Verdict chỉ là điều kiện **bắt buộc** cho `done` (trạng thái nghiệm thu). Các
 * status còn lại vẫn được đọc verdict và in ra, nhưng không bị chặn: chặn
 * `in_progress` sau một FAIL sẽ khoá đúng đường gửi trả của workflow, và chặn
 * `in_review` sẽ khoá mọi lần bàn giao vì lúc bàn giao chưa thể có verdict.
 * `--require-verdict` áp luật verdict (và luật CI đi kèm) cho **mọi** status khi
 * cần chặt hơn.
 */
import { spawnSync } from 'node:child_process';
import { decide, describeVerdict, STATUSES } from './lib/issue-gate.mjs';
import { decideCi, resolveHeadSha } from './lib/issue-ci.mjs';

const USAGE =
  'usage: node scripts/issue-gate.mjs <status> --issue <issue-id> [--dry-run] [--allow-qa] [--no-ci] [--require-verdict]';

const EXIT_OK = 0;
const EXIT_BLOCKED = 1;
const EXIT_WRITE_FAILED = 2;

/** Chỉ trạng thái nghiệm thu mới bắt buộc verdict PASS và CI xanh. */
const NEEDS_VERDICT = Object.freeze(['done']);

/** Field của `gh pr list` — đủ để so head, đọc rollup, và giải thích khi chặn. */
const PR_FIELDS = 'number,headRefOid,statusCheckRollup,mergeStateStatus,state,url';

/** Số PR đọc một lần. Head đang xét luôn là PR mới nhất của repo. */
const PR_LIMIT = '200';

/** CLI của platform. Không bao giờ để PATH quyết định khi daemon đã cấp đường dẫn. */
function cliPath() {
  const fromEnv = process.env.MULTICA_CLI_PATH?.trim();
  return fromEnv ? fromEnv : 'multica';
}

/**
 * `gh` dùng để đọc CI. Test đặt `ISSUE_GATE_GH` để không bao giờ chạm `gh` thật
 * (giống `MULTICA_CLI_PATH`, nhưng tách biến để hai shim không giẫm nhau).
 */
function ghPath() {
  const fromEnv = process.env.ISSUE_GATE_GH?.trim();
  return fromEnv ? fromEnv : 'gh';
}

/** @param {string[]} args */
function parseArgs(args) {
  /** @type {{status?: string, issue?: string, dryRun: boolean, allowQa: boolean, requireVerdict: boolean, noCi: boolean}} */
  const parsed = { dryRun: false, allowQa: false, requireVerdict: false, noCi: false };
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === '--issue') {
      parsed.issue = args[++i];
      if (!parsed.issue) throw new Error('--issue cần một giá trị <issue-id>');
    } else if (arg.startsWith('--issue=')) {
      parsed.issue = arg.slice('--issue='.length);
    } else if (arg === '--dry-run') {
      parsed.dryRun = true;
    } else if (arg === '--allow-qa') {
      parsed.allowQa = true;
    } else if (arg === '--require-verdict') {
      parsed.requireVerdict = true;
    } else if (arg === '--no-ci') {
      parsed.noCi = true;
    } else if (arg === '-h' || arg === '--help') {
      process.stdout.write(`${USAGE}\n`);
      process.exit(EXIT_OK);
    } else if (arg.startsWith('-')) {
      throw new Error(`cờ không hợp lệ: ${arg}`);
    } else if (parsed.status === undefined) {
      parsed.status = arg;
    } else {
      throw new Error(`tham số thừa: ${arg}`);
    }
  }
  if (!parsed.status) throw new Error('thiếu <status>');
  if (!STATUSES.includes(parsed.status)) {
    throw new Error(`status không hợp lệ: ${parsed.status} (hợp lệ: ${STATUSES.join('|')})`);
  }
  if (!parsed.issue) throw new Error('thiếu --issue <issue-id>');
  return parsed;
}

/**
 * Chạy một lệnh `multica` và trả nguyên exit code/stdout/stderr.
 * Không retry ở đây và cũng không retry ở người gọi.
 *
 * @param {string[]} argv
 */
function runMultica(argv) {
  const result = spawnSync(cliPath(), argv, {
    encoding: 'utf8',
    env: process.env,
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.error) {
    return { code: -1, stdout: '', stderr: `${cliPath()}: ${result.error.message}` };
  }
  return {
    code: result.status === null ? -1 : result.status,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
  };
}

/** @param {string} raw */
function parseCommentsJson(raw) {  const text = raw.trim();
  if (!text) return [];
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch {
    throw new Error(`output của \`multica issue comment list\` không phải JSON: ${text.slice(0, 200)}`);
  }
  if (Array.isArray(parsed)) return parsed;
  if (Array.isArray(parsed?.comments)) return parsed.comments;
  throw new Error('output JSON của `multica issue comment list` không có mảng comment');
}

/** Chạy `gh` cho phần CI. Không retry: một lần đọc, hỏng thì exit 2. */
function runGh(argv) {
  const result = spawnSync(ghPath(), argv, {
    encoding: 'utf8',
    env: process.env,
    maxBuffer: 32 * 1024 * 1024,
  });
  if (result.error) {
    return { code: -1, stdout: '', stderr: `${ghPath()}: ${result.error.message}` };
  }
  return {
    code: result.status === null ? -1 : result.status,
    stdout: result.stdout ?? '',
    stderr: result.stderr ?? '',
  };
}

/**
 * Danh sách PR của repo, để tìm PR có head đúng head của verdict.
 *
 * Lọc theo head ở phía gate (không dùng `--search`) vì `--search` của `gh` là
 * tìm kiếm mờ trên GitHub: nó có thể trả PR khác, còn `headRefOid` là so khớp
 * chính xác thứ gate cần làm bằng chứng.
 *
 * @returns {Array<Record<string, unknown>>}
 */
function listPullRequests() {
  const listing = runGh(['pr', 'list', '--state', 'all', '--json', PR_FIELDS, '--limit', PR_LIMIT]);
  if (listing.code !== 0) {
    fail(
      `issue-gate: không đọc được danh sách PR bằng \`gh pr list\` (exit ${listing.code}) — cần \`gh\` đã đăng nhập, hoặc --no-ci nếu repo không có CI/PR\n${listing.stderr.trim()}`,
      EXIT_WRITE_FAILED,
    );
  }
  const text = listing.stdout.trim();
  try {
    const parsed = text ? JSON.parse(text) : [];
    if (!Array.isArray(parsed)) throw new Error('không phải mảng PR');
    return parsed;
  } catch (error) {
    fail(
      `issue-gate: output \`gh pr list\` không phải JSON: ${/** @type {Error} */ (error).message} — ${text.slice(0, 200)}`,
      EXIT_WRITE_FAILED,
    );
    return [];
  }
}

function fail(message, code = EXIT_BLOCKED) {
  process.stderr.write(`${message}\n`);
  process.exit(code);
}

function main() {
  /** @type {{status: string, issue: string, dryRun: boolean, allowQa: boolean, requireVerdict: boolean}} */
  let options;
  try {
    options = /** @type {any} */ (parseArgs(process.argv.slice(2)));
  } catch (error) {
    process.stderr.write(`issue-gate: ${/** @type {Error} */ (error).message}\n${USAGE}\n`);
    process.exit(EXIT_WRITE_FAILED);
  }

  const { status, issue, dryRun, allowQa, noCi } = options;
  const requireVerdict = options.requireVerdict || NEEDS_VERDICT.includes(status);

  // `--full`, **không** `--roots-only`: reviewer trả lời verdict ngay trong thread
  // bàn giao (HYP-354: `## Duyệt CTO — FAIL` là reply của comment bàn giao), nên
  // chỉ đọc root sẽ không thấy verdict nào và cổng khoá vĩnh viễn. `--full` vì
  // chế độ list mặc định còn *fold* thread đã resolve về root + kết luận — một
  // verdict nằm giữa thread resolved sẽ biến mất khỏi output.
  const listing = runMultica(['issue', 'comment', 'list', issue, '--full', '--output', 'json']);
  if (listing.code !== 0) {
    fail(
      `issue-gate: không đọc được comment của ${issue} (exit ${listing.code})\n${listing.stderr.trim()}`,
      EXIT_WRITE_FAILED,
    );
  }

  /** @type {Array<Record<string, unknown>>} */
  let comments;
  try {
    comments = parseCommentsJson(listing.stdout);
  } catch (error) {
    fail(`issue-gate: ${/** @type {Error} */ (error).message}`, EXIT_WRITE_FAILED);
  }

  const decision = decide(comments, { allowQa, requireVerdict });
  process.stdout.write(
    `${decision.code}→${decision.outcome}${dryRun ? ' (dry-run)' : ''} — issue ${issue} → ${status}` +
      `${requireVerdict ? '' : ' (status không cần verdict)'}\n`,
  );
  process.stdout.write(`verdict gần nhất: ${describeVerdict(decision.latest)}\n`);
  if (decision.ignored) {
    process.stdout.write(
      `bỏ qua: ${describeVerdict(decision.ignored)} (thiếu --allow-qa)\n`,
    );
  }
  if (decision.note) process.stdout.write(`note: ${decision.note}\n`);

  if (decision.outcome === 'block') {
    fail(`issue-gate: chặn — ${decision.reason}`);
  }

  // ---- cổng CI (HYP-465) -------------------------------------------------
  // Verdict PASS chỉ nói "người review đã đọc head này". Nó không nói CI đã
  // xanh: HYP-464 được ghi `done` trong lúc job còn chạy rồi job chết. Nên khi
  // status cần verdict thì head còn phải là head của một PR xanh.
  //
  // Chỉ chạy cho status cần verdict: `in_review` (bàn giao, chưa ai review) và
  // `in_progress` (gửi trả để sửa) phải ghi được kể cả khi CI đỏ — đó chính là
  // hai đường dùng để *đi tới* một head xanh.
  if (requireVerdict) {
    const head = resolveHeadSha(comments, decision.latest);
    if (noCi) {
      const skipped = decideCi({ headSha: head.sha, headSource: head.source, headCommentId: head.commentId, noCi: true });
      process.stdout.write(`CI→${skipped.code} — ${skipped.note}\n`);
      process.stderr.write(`issue-gate: cảnh báo: ${skipped.note}\n`);
    } else {
      const ci = decideCi({
        headSha: head.sha,
        headSource: head.source,
        headCommentId: head.commentId,
        prs: listPullRequests(),
      });
      process.stdout.write(
        `CI→${ci.code} — head ${ci.head.sha ?? '(không xác định)'}` +
          `${ci.head.source === 'comment' ? ` (Head SHA lấy từ comment ${ci.head.commentId}, verdict không ghi)` : ''}` +
          `${ci.pr ? ` — PR #${ci.pr.number} (${ci.pr.url ?? ''})` : ''}\n`,
      );
      if (ci.checks.total > 0) {
        process.stdout.write(
          `check: ${ci.checks.passing.length} xanh, ${ci.checks.failing.length} đỏ, ${ci.checks.pending.length} chưa xong / ${ci.checks.total} tổng\n`,
        );
      }
      if (ci.outcome === 'block') fail(`issue-gate: chặn — ${ci.reason}`);
      if (ci.note) process.stdout.write(`note: ${ci.note}\n`);
    }
  } else {
    process.stdout.write('CI→SKIPPED — status này không cần verdict nên không cần CI xanh\n');
  }

  if (dryRun) {
    process.stdout.write('dry-run: không ghi trạng thái.\n');
    process.exit(EXIT_OK);
  }

  // Đúng một lần gọi ghi trạng thái. Platform từ chối thì in nguyên văn và
  // exit 2: gọi lại (`Request conflict`, `workflow_step_moved`) là bịa ra một
  // lần ghi thứ hai, không phải sửa lỗi.
  const write = runMultica(['issue', 'status', issue, status, '--output', 'json']);
  if (write.stdout.trim()) process.stdout.write(`${write.stdout.trim()}\n`);
  if (write.code !== 0) {
    process.stderr.write(
      `issue-gate: platform từ chối ghi trạng thái ${status} cho ${issue} (exit ${write.code}) — không thử lại\n${write.stderr.trim()}\n`,
    );
    process.exit(EXIT_WRITE_FAILED);
  }
  process.stdout.write(`đã ghi: ${issue} → ${status}\n`);
  process.exit(EXIT_OK);
}

main();
