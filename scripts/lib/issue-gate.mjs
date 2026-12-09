/**
 * Phần thuần (không I/O) của `scripts/issue-gate.mjs` (HYP-376).
 *
 * Ở đây chỉ có: nhận diện verdict trong comment, sắp thứ tự theo thời gian, và
 * quyết định allow/block. Mọi thứ chạm vào `multica` CLI nằm ở entry script, để
 * test đơn vị không cần fake CLI và test tích hợp chỉ phải giả lập một chỗ.
 */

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
 *
 * `BLOCKED` được nhận diện cùng `PASS`/`FAIL` (HYP-425): reviewer kết luận
 * "chưa review được" thì cổng phải chặn, không được lặng lẽ bỏ qua verdict đó
 * rồi lấy PASS cũ.
 */
const VERDICT_LINE =
  /^ {0,3}#{1,6}[ \t]*\*{0,2}[ \t]*(?:Duyệt[ \t]+)?(CTO|QA)[ \t]*\*{0,2}[ \t]*[—–-][ \t]*\*{0,2}[ \t]*(PASS|FAIL|BLOCKED)(?![A-Za-z])/iu;

/**
 * @typedef {object} Verdict
 * @property {string} kind        'CTO' | 'QA' — nhãn trên heading
 * @property {'PASS'|'FAIL'|'BLOCKED'} verdict
 * @property {string} authorId
 * @property {string} commentId
 * @property {string} createdAt   RFC3339, nguyên văn từ API
 * @property {string} label       heading đã khớp, để log đúng cái đã đọc
 * @property {number} index       vị trí comment trong response (tie-break)
 * @property {string|null} headSha  dòng `Head SHA:` của comment (HYP-425), `null` khi thiếu
 * @property {string|null} branch  dòng `Branch:` của comment, `null` khi thiếu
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
        verdict: /** @type {'PASS'|'FAIL'|'BLOCKED'} */ (match[2].toUpperCase()),
        authorId: String(comment.author_id ?? ''),
        commentId: String(comment.id ?? ''),
        createdAt: String(comment.created_at ?? ''),
        label: line.trim(),
        index,
        headSha: parseHeadSha(content),
        branch: parseBranch(content),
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

/**
 * Dòng `Head SHA: <sha>` trong comment verdict (HYP-425).
 *
 * Bắt buộc theo AC-1: verdict không có dòng này thì **không** được tính. Chấp
 * nhận in đậm quanh nhãn (`**Head SHA:**`) và backtick quanh sha, vì markdown
 * của reviewer hay viết vậy; chỉ khớp ở đầu dòng để câu văn nhắc tới "Head
 * SHA" không bị tính.
 */
const HEAD_SHA_LINE =
  /^ {0,3}(?:\*\*|__)?head[ \t]*sha[ \t]*(?:\*\*|__)?[ \t]*:[ \t]*(?:\*\*|__)?[ \t]*`?([0-9a-f]{7,40})`?(?![0-9a-f])/i;

/** Dòng `Branch: <branch>` — tuỳ chọn, chỉ để in ra cho người đọc. */
const BRANCH_LINE = /^ {0,3}(?:\*\*|__)?branch[ \t]*(?:\*\*|__)?[ \t]*:[ \t]*(?:\*\*|__)?[ \t]*`?([^\s`]+)`?/i;

/** SHA hợp lệ để so khớp: 7–40 ký tự hex. */
const SHA_SHAPE = /^[0-9a-f]{7,40}$/;

/**
 * Lấy `Head SHA` mà comment verdict khai báo.
 *
 * @param {string} content
 * @returns {string|null} sha đã hạ chữ thường, hoặc `null` khi thiếu/sai hình dạng
 */
export function parseHeadSha(content) {
  if (typeof content !== 'string') return null;
  for (const line of content.split(/\r?\n/)) {
    const match = HEAD_SHA_LINE.exec(line.trimEnd());
    if (match) return match[1].toLowerCase();
  }
  return null;
}

/**
 * Lấy `Branch` mà comment verdict khai báo (tuỳ chọn).
 *
 * @param {string} content
 * @returns {string|null}
 */
export function parseBranch(content) {
  if (typeof content !== 'string') return null;
  for (const line of content.split(/\r?\n/)) {
    const match = BRANCH_LINE.exec(line.trimEnd());
    if (match) return match[1];
  }
  return null;
}

/**
 * So khớp sha verdict với head đang xét.
 *
 * Cho phép verdict ghi sha ngắn (≥7 ký tự) khi nó là tiền tố của head đầy đủ —
 * `git rev-parse --short` là thứ reviewer hay copy. Ngược lại thì phải bằng
 * hẳn: một sha dài hơn head không thể là cùng commit.
 *
 * @param {string|null} verdictSha
 * @param {string|null} headSha
 * @returns {boolean}
 */
export function headMatches(verdictSha, headSha) {
  if (typeof verdictSha !== 'string' || typeof headSha !== 'string') return false;
  const a = verdictSha.trim().toLowerCase();
  const b = headSha.trim().toLowerCase();
  if (!SHA_SHAPE.test(a) || !SHA_SHAPE.test(b)) return false;
  if (a.length === b.length) return a === b;
  const [short, long] = a.length < b.length ? [a, b] : [b, a];
  return long.startsWith(short);
}

/** Mã quyết định của cổng review nghiêm ngặt (`decideReview`). */
export const REVIEW_CODES = Object.freeze([
  'PASS',
  'FAIL',
  'NONE',
  'UNVERIFIED',
  'SELF_REVIEW',
  'NO_HEAD_SHA',
  'HEAD_MISMATCH',
]);

/**
 * @typedef {object} ReviewDecision
 * @property {'allow'|'block'} outcome
 * @property {string} code                 một phần tử của `REVIEW_CODES`
 * @property {string} reason               rỗng khi allow
 * @property {Verdict|null} latest         verdict gần nhất (mọi tác giả)
 * @property {Verdict[]} verdicts          mọi verdict đọc được
 * @property {string} headSha              head đang xét (đã chuẩn hoá)
 * @property {string[]} reviewers          danh sách reviewer hợp lệ đã dùng
 * @property {string[]} codeAuthors        danh sách người viết code (không được tự duyệt)
 */

/** @param {unknown} value @returns {string[]} */
function idList(value) {
  if (!value) return [];
  const raw = value instanceof Set ? [...value] : Array.isArray(value) ? value : [value];
  return [...new Set(raw.map((item) => String(item ?? '').trim()).filter(Boolean))];
}

/**
 * Cổng review nghiêm ngặt của HYP-422/HYP-425: chỉ cho qua khi verdict gần nhất
 * là **PASS của reviewer hợp lệ, không phải người viết code, trên đúng head SHA
 * đang xét**.
 *
 * Thứ tự kiểm tra (dừng ở lỗi đầu tiên):
 *
 * 1. chưa có verdict nào → `NONE`;
 * 2. verdict gần nhất do agent không nằm trong `reviewers` → `UNVERIFIED`;
 * 3. verdict gần nhất do **người viết code** viết → `SELF_REVIEW` (kể cả khi
 *    agent đó có trong `reviewers` — không ai được tự nghiệm thu phần mình viết);
 * 4. verdict gần nhất không phải `PASS` (`FAIL` hoặc `BLOCKED`) → `FAIL`;
 * 5. verdict gần nhất thiếu dòng `Head SHA:` → `NO_HEAD_SHA` (AC-1: không được tính);
 * 6. `Head SHA` của verdict khác head đang xét → `HEAD_MISMATCH`;
 * 7. còn lại → `PASS` / `allow`.
 *
 * Luật dùng verdict **gần nhất theo thời gian**, không phải "verdict PASS gần
 * nhất": một FAIL sau PASS phải khoá cổng, và một verdict rác của agent khác
 * sau PASS cũng phải khoá cổng (không được lặng lẽ bỏ qua).
 *
 * @param {Array<Record<string, unknown>>} comments
 * @param {{reviewers?: unknown, codeAuthors?: unknown, headSha?: string}} options
 * @returns {ReviewDecision}
 */
export function decideReview(comments, options = {}) {
  const reviewers = idList(options.reviewers);
  const codeAuthors = idList(options.codeAuthors);
  const headSha = String(options.headSha ?? '').trim().toLowerCase();

  if (!SHA_SHAPE.test(headSha)) {
    throw new Error(`head đang xét không hợp lệ: "${options.headSha ?? ''}" — cần 7–40 ký tự hex`);
  }
  if (reviewers.length === 0) {
    throw new Error('thiếu danh sách reviewer hợp lệ — cấu hình qua --reviewer <agent-id>');
  }

  const verdicts = parseVerdicts(comments);
  const latest = verdicts.length > 0 ? verdicts[verdicts.length - 1] : null;
  /** @type {(code: string, reason: string) => ReviewDecision} */
  const block = (code, reason) => ({ outcome: 'block', code, reason, latest, verdicts, headSha, reviewers, codeAuthors });

  if (!latest) {
    return block('NONE', 'issue chưa có verdict nào — cần reviewer kết luận trước khi ghi trạng thái');
  }

  if (!reviewers.includes(latest.authorId)) {
    return block(
      'UNVERIFIED',
      `verdict không phải của reviewer hợp lệ: ${latest.verdict} do ${latest.authorId || 'thiếu author_id'} viết — reviewer hợp lệ: ${reviewers.join(', ')}`,
    );
  }

  if (codeAuthors.includes(latest.authorId)) {
    return block(
      'SELF_REVIEW',
      `verdict do người viết code của task viết (${latest.authorId}) — không được tự nghiệm thu phần mình viết; cần reviewer khác kết luận`,
    );
  }

  if (latest.verdict !== 'PASS') {
    return block(
      'FAIL',
      `verdict gần nhất là ${latest.verdict} (${latest.createdAt}) — sửa xong và được review lại trước khi ghi trạng thái`,
    );
  }

  if (!latest.headSha) {
    return block(
      'NO_HEAD_SHA',
      `verdict ${latest.verdict} thiếu dòng "Head SHA: <sha>" — verdict không được tính; reviewer phải ghi rõ head đã review`,
    );
  }

  if (!headMatches(latest.headSha, headSha)) {
    return block(
      'HEAD_MISMATCH',
      `verdict PASS ghi Head SHA ${latest.headSha} nhưng head đang xét là ${headSha} — head đã đổi sau khi review; cần review lại trên head hiện tại`,
    );
  }

  return { outcome: 'allow', code: 'PASS', reason: '', latest, verdicts, headSha, reviewers, codeAuthors };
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

  if (latest.verdict !== 'PASS') {
    return release(
      'FAIL',
      `verdict gần nhất là ${latest.verdict} (${latest.createdAt}, ${authorLabel(latest.authorId)}) — sửa xong và được review lại trước khi ghi trạng thái`,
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
