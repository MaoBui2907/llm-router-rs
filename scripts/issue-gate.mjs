#!/usr/bin/env node
/**
 * Cổng chặn ghi trạng thái issue theo verdict review (HYP-376).
 *
 *   node scripts/issue-gate.mjs <status> --issue <issue-id> [--dry-run] [--allow-qa]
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
 * `--dry-run` in quyết định và không ghi gì.
 *
 * Verdict chỉ là điều kiện **bắt buộc** cho `done` (trạng thái nghiệm thu). Các
 * status còn lại vẫn được đọc verdict và in ra, nhưng không bị chặn: chặn
 * `in_progress` sau một FAIL sẽ khoá đúng đường gửi trả của workflow, và chặn
 * `in_review` sẽ khoá mọi lần bàn giao vì lúc bàn giao chưa thể có verdict.
 * `--require-verdict` áp luật verdict cho **mọi** status khi cần chặt hơn.
 */
import { spawnSync } from 'node:child_process';
import { decide, describeVerdict, STATUSES } from './lib/issue-gate.mjs';

const USAGE =
  'usage: node scripts/issue-gate.mjs <status> --issue <issue-id> [--dry-run] [--allow-qa] [--require-verdict]';

const EXIT_OK = 0;
const EXIT_BLOCKED = 1;
const EXIT_WRITE_FAILED = 2;

/** Chỉ trạng thái nghiệm thu mới bắt buộc verdict PASS. */
const NEEDS_VERDICT = Object.freeze(['done']);

/** CLI của platform. Không bao giờ để PATH quyết định khi daemon đã cấp đường dẫn. */
function cliPath() {
  const fromEnv = process.env.MULTICA_CLI_PATH?.trim();
  return fromEnv ? fromEnv : 'multica';
}

/** @param {string[]} args */
function parseArgs(args) {
  /** @type {{status?: string, issue?: string, dryRun: boolean, allowQa: boolean, requireVerdict: boolean}} */
  const parsed = { dryRun: false, allowQa: false, requireVerdict: false };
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
function parseCommentsJson(raw) {
  const text = raw.trim();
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

  const { status, issue, dryRun, allowQa } = options;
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
