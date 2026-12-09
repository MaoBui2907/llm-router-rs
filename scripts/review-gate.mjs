#!/usr/bin/env node
/**
 * Cổng review nghiêm ngặt trước khi ghi `done` / mở PR (HYP-422, HYP-425).
 *
 *   node scripts/review-gate.mjs done --issue <issue-id> \
 *        --reviewer <agent-id> [--reviewer <agent-id> ...] \
 *        [--code-author <id> ...] [--head <sha>] [--dry-run]
 *
 * Khác với `scripts/issue-gate.mjs` (cổng verdict theo loại reviewer, không
 * kiểm head), cổng này chỉ cho qua khi **verdict gần nhất là PASS của reviewer
 * hợp lệ, không phải người viết code, trên đúng head SHA đang xét**.
 *
 *   - verdict phải có dòng `Head SHA: <sha>`; thiếu dòng này thì verdict không
 *     được tính (AC-1);
 *   - PASS ghi head khác head đang xét → chặn (head đã đổi sau khi review);
 *   - PASS do người viết code viết → chặn, kể cả khi agent đó nằm trong
 *     `--reviewer`;
 *   - không có đường lách nào cho phép `done` khi thiếu reviewer PASS trên đúng
 *     head: không có cờ "bỏ qua", không có fallback reviewer mặc định.
 *
 * Nguồn head đang xét: `--head <sha>` nếu truyền tường minh, ngược lại
 * `git rev-parse HEAD` của thư mục đang chạy. Output luôn in head nào đã dùng.
 *
 * Người viết code mặc định = `assignee_id` của issue khi assignee là agent
 * (người bàn giao), cộng với mọi `--code-author` truyền thêm.
 *
 * Exit: 0 = qua cổng (đã ghi, hoặc `--dry-run`); 1 = bị chặn, **không** gọi
 * lệnh ghi nào; 2 = không kết luận được (sai tham số, không đọc được comment /
 * issue / head, hoặc platform từ chối lệnh ghi — không retry).
 */
import { spawnSync } from 'node:child_process';
import { decideReview, describeVerdict, parseVerdicts } from './lib/issue-gate.mjs';

const USAGE = [
  'usage: node scripts/review-gate.mjs done --issue <issue-id> --reviewer <agent-id>',
  '                                    [--reviewer <agent-id> ...] [--code-author <id> ...]',
  '                                    [--head <sha>] [--dry-run]',
].join('\n');

const EXIT_OK = 0;
const EXIT_BLOCKED = 1;
const EXIT_ERROR = 2;

/** Cổng này chỉ áp cho trạng thái nghiệm thu. */
const ALLOWED_STATUSES = Object.freeze(['done']);

/** CLI của platform. Không bao giờ để PATH quyết định khi daemon đã cấp đường dẫn. */
function cliPath() {
  const fromEnv = process.env.MULTICA_CLI_PATH?.trim();
  return fromEnv ? fromEnv : 'multica';
}

/** @param {string[]} args */
function parseArgs(args) {
  /** @type {{status?: string, issue?: string, reviewers: string[], codeAuthors: string[], head?: string, dryRun: boolean}} */
  const parsed = { reviewers: [], codeAuthors: [], dryRun: false };
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    if (arg === '--issue' || arg === '--reviewer' || arg === '--code-author' || arg === '--head') {
      const value = args[++i];
      if (!value) throw new Error(`${arg} cần một giá trị`);
      if (arg === '--issue') parsed.issue = value;
      else if (arg === '--reviewer') parsed.reviewers.push(value);
      else if (arg === '--code-author') parsed.codeAuthors.push(value);
      else parsed.head = value;
    } else if (arg.startsWith('--issue=')) {
      parsed.issue = arg.slice('--issue='.length);
    } else if (arg.startsWith('--reviewer=')) {
      parsed.reviewers.push(arg.slice('--reviewer='.length));
    } else if (arg.startsWith('--code-author=')) {
      parsed.codeAuthors.push(arg.slice('--code-author='.length));
    } else if (arg.startsWith('--head=')) {
      parsed.head = arg.slice('--head='.length);
    } else if (arg === '--dry-run') {
      parsed.dryRun = true;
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
  if (!ALLOWED_STATUSES.includes(parsed.status)) {
    throw new Error(`status không hợp lệ: ${parsed.status} (cổng này chỉ nhận: ${ALLOWED_STATUSES.join('|')})`);
  }
  if (!parsed.issue) throw new Error('thiếu --issue <issue-id>');
  if (parsed.reviewers.length === 0) {
    throw new Error('thiếu --reviewer <agent-id> — không có reviewer hợp lệ thì không có gì để nghiệm thu');
  }
  return /** @type {any} */ (parsed);
}

/**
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
function parseJson(raw, what) {
  const text = raw.trim();
  if (!text) throw new Error(`output của \`${what}\` rỗng`);
  try {
    return JSON.parse(text);
  } catch {
    throw new Error(`output của \`${what}\` không phải JSON: ${text.slice(0, 200)}`);
  }
}

/** @param {unknown} value */
function commentsOf(value) {
  if (Array.isArray(value)) return value;
  if (Array.isArray(/** @type {any} */ (value)?.comments)) return /** @type {any} */ (value).comments;
  throw new Error('output JSON của `multica issue comment list` không có mảng comment');
}

function fail(message, code = EXIT_BLOCKED) {
  process.stderr.write(`${message}\n`);
  process.exit(code);
}

/** Head đang xét: `--head` ưu tiên, ngược lại `git rev-parse HEAD`. */
function resolveHead(explicit) {
  if (explicit) return { sha: explicit.trim().toLowerCase(), source: '--head' };
  const git = spawnSync('git', ['rev-parse', 'HEAD'], { encoding: 'utf8' });
  if (git.error || git.status !== 0) {
    throw new Error(
      `không xác định được head đang xét: \`git rev-parse HEAD\` thất bại (${(git.stderr ?? git.error?.message ?? '').trim() || `exit ${git.status}`}) — truyền --head <sha> tường minh`,
    );
  }
  return { sha: (git.stdout ?? '').trim().toLowerCase(), source: 'git rev-parse HEAD' };
}

function main() {
  let options;
  try {
    options = parseArgs(process.argv.slice(2));
  } catch (error) {
    process.stderr.write(`review-gate: ${/** @type {Error} */ (error).message}\n${USAGE}\n`);
    process.exit(EXIT_ERROR);
  }

  const { status, issue, dryRun } = options;

  /** @type {{sha: string, source: string}} */
  let head;
  try {
    head = resolveHead(options.head);
  } catch (error) {
    fail(`review-gate: ${/** @type {Error} */ (error).message}`, EXIT_ERROR);
  }

  // `--full`, không `--roots-only`: reviewer trả lời verdict trong thread bàn
  // giao (HYP-354), và list mặc định còn fold thread đã resolve.
  const listing = runMultica(['issue', 'comment', 'list', issue, '--full', '--output', 'json']);
  if (listing.code !== 0) {
    fail(
      `review-gate: không đọc được comment của ${issue} (exit ${listing.code})\n${listing.stderr.trim()}`,
      EXIT_ERROR,
    );
  }

  /** @type {Array<Record<string, unknown>>} */
  let comments;
  try {
    comments = commentsOf(parseJson(listing.stdout, 'multica issue comment list'));
  } catch (error) {
    fail(`review-gate: ${/** @type {Error} */ (error).message}`, EXIT_ERROR);
  }

  // Người viết code mặc định = assignee agent của issue. Không đọc được issue
  // thì không kết luận được (exit 2), không đoán.
  const got = runMultica(['issue', 'get', issue, '--output', 'json']);
  if (got.code !== 0) {
    fail(
      `review-gate: không đọc được issue ${issue} (exit ${got.code})\n${got.stderr.trim()}`,
      EXIT_ERROR,
    );
  }
  /** @type {string[]} */
  let codeAuthors;
  try {
    const issueJson = /** @type {any} */ (parseJson(got.stdout, 'multica issue get'));
    const assignee = issueJson?.assignee_type === 'agent' ? String(issueJson?.assignee_id ?? '') : '';
    codeAuthors = [...new Set([...options.codeAuthors, assignee].filter(Boolean))];
  } catch (error) {
    fail(`review-gate: ${/** @type {Error} */ (error).message}`, EXIT_ERROR);
  }

  /** @type {import('./lib/issue-gate.mjs').ReviewDecision} */
  let decision;
  try {
    decision = decideReview(comments, {
      reviewers: options.reviewers,
      codeAuthors,
      headSha: head.sha,
    });
  } catch (error) {
    fail(`review-gate: ${/** @type {Error} */ (error).message}`, EXIT_ERROR);
  }

  process.stdout.write(
    `${decision.code}→${decision.outcome}${dryRun ? ' (dry-run)' : ''} — issue ${issue} → ${status}\n`,
  );
  process.stdout.write(`head đang xét: ${head.sha} (nguồn: ${head.source})\n`);
  process.stdout.write(`reviewer hợp lệ: ${decision.reviewers.join(', ')}\n`);
  process.stdout.write(`người viết code (không được tự duyệt): ${decision.codeAuthors.join(', ') || '(không có)'}\n`);
  process.stdout.write(`verdict gần nhất: ${describeVerdict(decision.latest)}\n`);
  if (decision.latest) {
    process.stdout.write(
      `head verdict ghi: ${decision.latest.headSha ?? '(thiếu dòng Head SHA)'}` +
        `${decision.latest.branch ? ` · branch ${decision.latest.branch}` : ''}\n`,
    );
  }
  process.stdout.write(`số verdict đọc được: ${parseVerdicts(comments).length}\n`);

  if (decision.outcome === 'block') {
    fail(`review-gate: chặn — ${decision.reason}`);
  }

  if (dryRun) {
    process.stdout.write('dry-run: không ghi trạng thái.\n');
    process.exit(EXIT_OK);
  }

  // Đúng một lần gọi ghi trạng thái; platform từ chối thì in nguyên văn, exit 2.
  const write = runMultica(['issue', 'status', issue, status, '--output', 'json']);
  if (write.stdout.trim()) process.stdout.write(`${write.stdout.trim()}\n`);
  if (write.code !== 0) {
    process.stderr.write(
      `review-gate: platform từ chối ghi trạng thái ${status} cho ${issue} (exit ${write.code}) — không thử lại\n${write.stderr.trim()}\n`,
    );
    process.exit(EXIT_ERROR);
  }
  process.stdout.write(`đã ghi: ${issue} → ${status}\n`);
  process.exit(EXIT_OK);
}

main();
