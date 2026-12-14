/**
 * Phần thuần (không I/O) của `scripts/issue-gate.mjs` (HYP-376).
 *
 * Ở đây chỉ có: nhận diện verdict trong comment, sắp thứ tự theo thời gian, và
 * quyết định allow/block. Mọi thứ chạm vào `multica` CLI nằm ở entry script, để
 * test đơn vị không cần fake CLI và test tích hợp chỉ phải giả lập một chỗ.
 *
 * Cổng CI (đọc `statusCheckRollup` của PR) ở `./issue-ci.mjs` (HYP-465): verdict
 * PASS chưa đủ để ghi `done`, head còn phải là head của một PR xanh.
 */
import { parseHeadSha } from './issue-ci.mjs';

/** Reviewer hợp lệ cho verdict `## Duyệt CTO — PASS/FAIL`. */
export const REVIEWERS = Object.freeze({
  cto: 'b66756f8-9fea-4c67-8c5a-b63fa0de101b',
  ceo: '40648c92-8a5b-4b0d-b29e-5689ce73bed7',
});

/**
 * Agent QA — chỉ được tính khi chạy với `--allow-qa`, và chỉ cho verdict
 * `## QA — PASS/FAIL`. Verdict `## Duyệt CTO — …` do QA viết vẫn bị chặn.
 */
export const QA_AGENT_ID = '6cd8ed40-40fc-4231-be2a-adaae79e74d4';

export const STATUSES = Object.freeze([
  'done',
  'in_progress',
  'in_review',
  'blocked',
  'cancelled',
]);

/**
 * Một dòng heading mang verdict. Chấp nhận `##`/`###`, in đậm quanh nhãn,
 * `Duyệt` có hoặc không (`## QA — PASS` là dạng repo này đang dùng), và gạch
 * ngang `—`/`–`/`-`: cùng một verdict nhưng markdown hay bị viết khác nhau.
 * Chỉ khớp ở *đầu dòng* như một heading, nên câu văn nhắc tới verdict (kể cả
 * trích dẫn trong thân comment, vốn bắt đầu bằng `>`) không bị tính.
 */
const VERDICT_LINE =
  /^ {0,3}#{1,6}[ \t]*\*{0,2}[ \t]*(?:Duyệt[ \t]+)?(CTO|QA)[ \t]*\*{0,2}[ \t]*[—–-][ \t]*\*{0,2}[ \t]*(PASS|FAIL)(?![A-Za-z])/iu;

/**
 * @typedef {object} Verdict
 * @property {string} kind        'CTO' | 'QA' — nhãn trên heading
 * @property {'PASS'|'FAIL'} verdict
 * @property {string} authorId
 * @property {string} commentId
 * @property {string} createdAt   RFC3339, nguyên văn từ API
 * @property {string} label       heading đã khớp, để log đúng cái đã đọc
 * @property {string|null} headSha  `Head SHA:` trong cùng comment, null khi verdict không ghi
 * @property {number} index       vị trí comment trong response (tie-break)
 */

/**
 * Nhận diện mọi verdict trong danh sách comment gốc, sắp tăng dần theo thời
 * gian. Cùng `created_at` thì comment xuất hiện sau trong response thắng — thứ
 * tự đó là thứ tự server trả về, ổn định giữa các lần đọc.
 *
 * @param {Array<Record<string, unknown>>} comments
 * @returns {Verdict[]}
 */
export function parseVerdicts(comments) {
  /** @type {Verdict[]} */
  const found = [];
  if (!Array.isArray(comments)) return found;

  comments.forEach((comment, index) => {
    const content = typeof comment?.content === 'string' ? comment.content : '';
    for (const line of content.split(/\r?\n/)) {
      const match = VERDICT_LINE.exec(line.trimEnd());
      if (!match) continue;
      found.push({
        kind: /** @type {'CTO'|'QA'} */ (match[1].toUpperCase()),
        verdict: /** @type {'PASS'|'FAIL'} */ (match[2].toUpperCase()),
        authorId: String(comment.author_id ?? ''),
        commentId: String(comment.id ?? ''),
        createdAt: String(comment.created_at ?? ''),
        label: line.trim(),
        // Head mà verdict này duyệt. Cổng CI so `headRefOid` của PR với nó
        // (HYP-465): verdict PASS trên head A không mở cổng cho head B.
        headSha: parseHeadSha(content),
        index,
      });
      // Một comment chỉ mang một verdict: dòng đầu tiên là dòng của nó.
      break;
    }
  });

  return found.sort((a, b) => {
    const at = Date.parse(a.createdAt);
    const bt = Date.parse(b.createdAt);
    const aKey = Number.isNaN(at) ? 0 : at;
    const bKey = Number.isNaN(bt) ? 0 : bt;
    if (aKey !== bKey) return aKey - bKey;
    return a.index - b.index;
  });
}

/** @param {Verdict['authorId']} authorId @param {Verdict['kind']} kind @param {boolean} allowQa */
export function isReviewer(authorId, kind, allowQa) {
  if (authorId === REVIEWERS.cto || authorId === REVIEWERS.ceo) return true;
  return allowQa && kind === 'QA' && authorId === QA_AGENT_ID;
}

/** Tên người viết để in ra log — id trần khó đọc khi review. */
export function authorLabel(authorId) {
  if (authorId === REVIEWERS.cto) return 'CTO';
  if (authorId === REVIEWERS.ceo) return 'CEO';
  if (authorId === QA_AGENT_ID) return 'QA';
  return 'không rõ';
}

/** @param {Verdict|null} verdict */
export function describeVerdict(verdict) {
  if (!verdict) return '(không có verdict)';
  return `${verdict.label ?? `## Duyệt ${verdict.kind} — ${verdict.verdict}`} — ${authorLabel(
    verdict.authorId,
  )} ${verdict.authorId} — ${verdict.createdAt} (${verdict.commentId})`;
}

/**
 * @typedef {object} Decision
 * @property {'allow'|'block'} outcome
 * @property {Verdict[]} verdicts     mọi verdict đọc được (đã lọc theo --allow-qa)
 * @property {Verdict|null} latest    verdict gần nhất *hợp lệ về loại* (CTO, và QA khi --allow-qa)
 * @property {Verdict|null} ignored   verdict gần nhất bị bỏ qua vì thiếu --allow-qa
 * @property {string} reason          rỗng khi allow
 * @property {string} note            ghi chú in kèm khi allow (vd: status không cần verdict)
 * @property {string} code            'PASS' | 'FAIL' | 'NONE' | 'UNVERIFIED' — cho dòng `<code>→<outcome>`
 */

/**
 * Quyết định cổng.
 *
 * `requireVerdict` mặc định `true`: verdict gần nhất phải là PASS của reviewer.
 * Chỉ status `done` cần luật đó — xem `NEEDS_VERDICT` trong entry script. Với
 * status khác, verdict vẫn được đọc và in ra làm ngữ cảnh, nhưng không chặn:
 * chặn `in_progress` sau một FAIL sẽ khoá đúng đường gửi trả mà workflow bắt
 * buộc dùng, còn chặn `in_review` sẽ khoá mọi lần bàn giao (chưa ai review nên
 * chưa thể có verdict).
 *
 * Với `requireVerdict`, thứ tự kiểm tra: chưa có verdict → verdict không phải
 * của reviewer → verdict gần nhất là FAIL → PASS. Một comment giả `PASS` của
 * Engineer không bao giờ mở cổng, kể cả khi nó là verdict gần nhất.
 *
 * @param {Array<Record<string, unknown>>} comments
 * @param {{allowQa?: boolean, requireVerdict?: boolean}} [options]
 * @returns {Decision}
 */
export function decide(comments, options = {}) {
  const allowQa = options.allowQa === true;
  const requireVerdict = options.requireVerdict !== false;
  const all = parseVerdicts(comments);
  const relevant = all.filter((v) => v.kind === 'CTO' || allowQa);
  // Verdict bị loại = verdict không nằm trong `relevant` (hiện chỉ là verdict QA
  // khi thiếu --allow-qa). Lấy theo đúng tập đó, không lấy phần tử cuối của
  // `all`: ca bình thường là QA kết luận trước rồi CTO kết luận sau, nên
  // `all[last]` chính là verdict đang được dùng — in ra một dòng vừa dùng vừa
  // nói "bỏ qua" chính nó (CTO FAIL vòng 1 HYP-376).
  const dropped = all.filter((v) => !(v.kind === 'CTO' || allowQa));
  const ignored = dropped.length > 0 ? dropped[dropped.length - 1] : null;
  const latest = relevant.length > 0 ? relevant[relevant.length - 1] : null;

  /** Helper: allow/block, thêm `note` khi cổng không bắt buộc verdict. */
  const release = (code, reason) => {
    const decision = {
      outcome: requireVerdict ? 'block' : 'allow',
      verdicts: relevant,
      latest,
      ignored,
      code,
      reason: requireVerdict ? reason : '',
    };
    if (!requireVerdict) {
      decision.note =
        code === 'NONE'
          ? 'status này không cần verdict — cho qua, chưa có verdict nào được ghi nhận'
          : `status này không cần verdict — cho qua dù verdict gần nhất là ${code}`;
    }
    return decision;
  };

  if (!latest) {
    return release(
      'NONE',
      ignored
        ? `chỉ có verdict ${ignored.kind} (${ignored.verdict}) và chưa bật --allow-qa — không có verdict của reviewer`
        : 'issue chưa có verdict nào — cần CTO (hoặc CEO) kết luận trước khi ghi trạng thái',
    );
  }

  if (!isReviewer(latest.authorId, latest.kind, allowQa)) {
    return release(
      'UNVERIFIED',
      `verdict không phải của reviewer: ${latest.verdict} do ${authorLabel(
        latest.authorId,
      )} (${latest.authorId || 'thiếu author_id'}) viết — chỉ CTO ${REVIEWERS.cto} hoặc CEO ${
        REVIEWERS.ceo
      } được tính`,
    );
  }

  if (latest.verdict === 'FAIL') {
    return release(
      'FAIL',
      `verdict gần nhất là FAIL (${latest.createdAt}, ${authorLabel(latest.authorId)}) — sửa xong và được review lại trước khi ghi trạng thái`,
    );
  }

  return {
    outcome: 'allow',
    verdicts: relevant,
    latest,
    ignored,
    code: 'PASS',
    reason: '',
  };
}
