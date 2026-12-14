/**
 * Phần thuần (không I/O) của **cổng CI** trong `scripts/issue-gate.mjs` (HYP-465).
 *
 * Sự cố sinh ra file này: HYP-464 / PR #59 được gate ghi `done` lúc 00:34:55
 * trong khi job `fmt + clippy + test` còn đang chạy và chết lúc 00:35:56 với
 * `error[E0599]`. Verdict QA và verdict CTO đều "PASS" trên đúng head đó — cả
 * hai chỉ kiểm bằng toolchain local (1.100.1), không ai đọc kết quả CI trên
 * GitHub. Nên `done` phải có thêm một điều kiện nữa: **PR xanh, và head của PR
 * khớp đúng `Head SHA:` mà verdict đã duyệt**.
 *
 * Ở đây chỉ có: đọc `Head SHA:` từ comment, chọn PR cần đọc (từ link PR nêu
 * trong comment hoặc `--pr`), tìm PR ứng với head, gộp `statusCheckRollup`
 * thành đỏ/vàng/xanh, và quyết định. Mọi thứ gọi `gh` nằm ở entry script — test
 * đơn vị không cần mạng, không cần GitHub.
 */

/**
 * Kết luận của một check đã xong và tính là **đỏ**.
 *
 * `CANCELLED` nằm ở đây chứ không ở "bỏ qua": check bị huỷ trên head này nghĩa
 * là head này chưa từng được kiểm xong (concurrency của `ci.yml` huỷ run cũ khi
 * có commit mới — nếu head *đang xét* bị huỷ thì đó là head không có kết quả).
 */
const FAIL_STATES = Object.freeze([
  'FAILURE',
  'TIMED_OUT',
  'CANCELLED',
  'ACTION_REQUIRED',
  'STARTUP_FAILURE',
  'ERROR',
]);

/** Kết luận tính là **xanh** (đã xong, không phải lỗi của head này). */
const PASS_STATES = Object.freeze(['SUCCESS', 'NEUTRAL', 'SKIPPED']);

const FAIL_SET = new Set(FAIL_STATES);
const PASS_SET = new Set(PASS_STATES);

/**
 * Dòng `Head SHA:` trong comment bàn giao / verdict.
 *
 * Chấp nhận đúng những dạng người thật đã viết trong repo này:
 *
 *   **Head SHA: `0f51ce00a3f8aa09c0211907701f5de49ada5315`**
 *   Head SHA: af2a8873e29e340b2188bb73e6f27311cdce5a6a
 *   `Head SHA:` `abc1234`
 *
 * SHA ngắn (>= 7 ký tự) được chấp nhận và so theo tiền tố: verdict cũ trong
 * HYP-464 dùng cả hai dạng, và từ chối dạng ngắn sẽ khoá đúng những issue đã
 * được duyệt bằng tay.
 */
const HEAD_SHA_RE = /head[ \t]+sha[ \t*_`]*(?:[:：][ \t*_`]*)?([0-9a-f]{7,40})(?![0-9a-f])/iu;

/** Comment bắt đầu bằng verdict thì `Head SHA:` của nó là head verdict duyệt. */
const VERDICT_HEADING_RE = /^ {0,3}#{1,6}[ \t]*\*{0,2}[ \t]*(?:Duyệt[ \t]+)?(?:CTO|QA)[ \t]*\*{0,2}[ \t]*[—–-][ \t]*\*{0,2}[ \t]*(?:PASS|FAIL)/iu;

/**
 * Link PR trong comment — nguồn **duy nhất** để cổng biết phải đọc PR nào.
 *
 * Vì sao không dùng `gh pr list` của repo hiện tại: cổng được chạy từ nhiều
 * checkout/workdir khác nhau (mỗi agent một cây), nên repo theo `cwd` có thể là
 * repo khác hẳn issue đang xét. URL trong comment tự mang `owner/repo`, nên
 * `gh pr view <n> --repo owner/repo` là cwd-independent — đúng thứ cổng cần.
 */
const PR_URL_RE = /https?:\/\/(?:www\.)?github\.com\/([\w.-]+)\/([\w.-]+)\/pull\/(\d+)/giu;

/** Tối đa số PR đọc cho một lần quyết định (mỗi PR một lần gọi `gh`). */
export const PR_CANDIDATE_LIMIT = 5;

/**
 * @param {unknown} content
 * @returns {string|null} SHA thường hoá (lowercase) hoặc null khi không có
 */
export function parseHeadSha(content) {
  if (typeof content !== 'string' || !content) return null;
  const match = HEAD_SHA_RE.exec(content);
  return match ? match[1].toLowerCase() : null;
}

/**
 * Head mà verdict đang dựa vào.
 *
 * Ưu tiên `Head SHA:` trong chính comment verdict (đó là head được duyệt). Khi
 * verdict không ghi head — dạng verdict cũ, trước HYP-422 — lấy `Head SHA:` của
 * comment **mới nhất** có ghi, vốn là comment bàn giao của head đang xét. Nguồn
 * được trả về để entry script in ra: người đọc phải biết cổng đang so với head
 * nào, và khi nó rơi về fallback thì đó là chỗ cần siết lại cách viết verdict.
 *
 * @param {Array<Record<string, unknown>>} comments
 * @param {{commentId?: string, headSha?: string|null}|null} verdict
 * @returns {{sha: string|null, source: 'verdict'|'comment'|'none', commentId: string|null}}
 */
export function resolveHeadSha(comments, verdict) {
  const list = Array.isArray(comments) ? comments.filter(Boolean) : [];
  if (verdict?.headSha) {
    return { sha: String(verdict.headSha).toLowerCase(), source: 'verdict', commentId: verdict.commentId ?? null };
  }

  // Fallback: comment mới nhất có `Head SHA:`, không phải comment verdict (một
  // verdict *khác* head sẽ làm cổng so sai head).
  const ordered = list
    .map((comment, index) => ({
      comment,
      index,
      at: Date.parse(String(comment.created_at ?? '')),
    }))
    .sort((a, b) => {
      const at = Number.isNaN(a.at) ? 0 : a.at;
      const bt = Number.isNaN(b.at) ? 0 : b.at;
      if (at !== bt) return bt - at;
      return b.index - a.index;
    });

  for (const { comment } of ordered) {
    const content = typeof comment.content === 'string' ? comment.content : '';
    if (VERDICT_HEADING_RE.test(content.split(/\r?\n/, 1)[0] ?? '')) continue;
    const sha = parseHeadSha(content);
    if (sha) return { sha, source: 'comment', commentId: String(comment.id ?? '') || null };
  }
  return { sha: null, source: 'none', commentId: null };
}

/**
 * Các PR mà comment của issue nêu, mới nhất trước, đã khử trùng lặp.
 *
 * `prOverride` (từ `--pr <n|url>`) thắng và bỏ hẳn bước dò: khi một comment
 * nêu nhiều PR (bàn giao + PR phụ), người chạy chỉ đúng PR cần kiểm.
 *
 * @param {Array<Record<string, unknown>>} comments
 * @param {{prOverride?: {number: number, owner?: string|null, repo?: string|null, url?: string|null}|null}} [options]
 * @returns {Array<{number: number, owner: string|null, repo: string|null, url: string|null,
 *                  from: 'comment'|'flag', commentId: string|null}>}
 */
export function collectPrCandidates(comments, options = {}) {
  const pinned = options.prOverride ?? null;
  if (pinned) {
    return [
      {
        number: Number(pinned.number),
        owner: pinned.owner ?? null,
        repo: pinned.repo ?? null,
        url: pinned.url ?? null,
        from: 'flag',
        commentId: null,
      },
    ];
  }

  const list = Array.isArray(comments) ? comments.filter(Boolean) : [];
  const ordered = list
    .map((comment, index) => ({ comment, index, at: Date.parse(String(comment.created_at ?? '')) }))
    .sort((a, b) => {
      const at = Number.isNaN(a.at) ? 0 : a.at;
      const bt = Number.isNaN(b.at) ? 0 : b.at;
      if (at !== bt) return bt - at;
      return b.index - a.index;
    });

  /** @type {Array<{number: number, owner: string|null, repo: string|null, url: string|null, from: 'comment'|'flag', commentId: string|null}>} */
  const out = [];
  const seen = new Set();
  for (const { comment } of ordered) {
    const content = typeof comment.content === 'string' ? comment.content : '';
    if (!content) continue;
    for (const match of content.matchAll(PR_URL_RE)) {
      const owner = match[1];
      const repo = match[2];
      const number = Number(match[3]);
      const key = `${owner}/${repo}#${number}`.toLowerCase();
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({
        number,
        owner,
        repo,
        url: `https://github.com/${owner}/${repo}/pull/${number}`,
        from: 'comment',
        commentId: String(comment.id ?? '') || null,
      });
    }
  }
  return out;
}

/**
 * `--pr <n|url>` → ứng viên PR. Số trần không mang repo: khi đó repo lấy theo
 * `cwd` (đúng như `gh` làm), còn URL thì chỉ đúng `owner/repo` của nó.
 *
 * @param {string} value
 * @returns {{number: number, owner: string|null, repo: string|null, url: string|null}}
 */
export function parsePrRef(value) {
  const text = String(value ?? '').trim();
  if (!text) throw new Error('--pr cần một giá trị <n|url>');
  const url = /^https?:\/\/(?:www\.)?github\.com\/([\w.-]+)\/([\w.-]+)\/pull\/(\d+)\/?$/iu.exec(text);
  if (url) {
    const owner = url[1];
    const repo = url[2];
    const number = Number(url[3]);
    return { number, owner, repo, url: `https://github.com/${owner}/${repo}/pull/${number}` };
  }
  const bare = /^#?(\d+)$/.exec(text);
  if (bare) return { number: Number(bare[1]), owner: null, repo: null, url: null };
  throw new Error(
    `--pr không hợp lệ: ${text} (cần số PR hoặc URL https://github.com/<owner>/<repo>/pull/<n>)`,
  );
}

/**
 * PR có head đúng `sha`. So theo tiền tố để nhận cả SHA ngắn trong verdict;
 * nhiều PR cùng head (mở lại, hoặc head đã merge) thì ưu tiên PR đang mở rồi
 * tới số lớn nhất — đó là PR mà reviewer/merge gate đang nhìn.
 *
 * @param {Array<Record<string, unknown>>} prs
 * @param {string} sha
 * @returns {Record<string, unknown>|null}
 */
export function findPrForHead(prs, sha) {
  if (!Array.isArray(prs) || !sha) return null;
  const wanted = String(sha).toLowerCase();
  const matches = prs.filter((pr) => {
    const head = typeof pr?.headRefOid === 'string' ? pr.headRefOid.toLowerCase() : '';
    return head.length > 0 && (head === wanted || head.startsWith(wanted));
  });
  if (matches.length === 0) return null;
  const rank = (pr) => {
    const state = String(pr?.state ?? '').toUpperCase();
    return (state === 'OPEN' ? 1_000_000 : 0) + (Number(pr?.number) || 0);
  };
  return matches.sort((a, b) => rank(b) - rank(a))[0];
}

/** Tên một check để in ra; CheckRun có `name`, StatusContext có `context`. */
function checkName(check) {
  const name = check?.name ?? check?.context ?? check?.workflowName ?? '';
  return String(name).trim() || '(không tên)';
}

/**
 * Gộp `statusCheckRollup` của GitHub thành ba nhóm.
 *
 * Hai hình dạng cùng nằm trong rollup:
 *   - CheckRun: `status` (`QUEUED|IN_PROGRESS|COMPLETED|WAITING|PENDING`) + `conclusion`
 *   - StatusContext: `state` (`SUCCESS|FAILURE|ERROR|PENDING|EXPECTED`)
 *
 * Luật: chỉ `COMPLETED` + conclusion xanh là xanh; mọi thứ chưa xong (kể cả
 * `conclusion: null`) là vàng; conclusion lạ là vàng — không đoán xanh cho một
 * trạng thái mình không biết.
 *
 * @param {unknown} rollup
 * @returns {{total: number, passing: string[], failing: string[], pending: string[]}}
 */
export function summarizeRollup(rollup) {
  const checks = Array.isArray(rollup) ? rollup.filter(Boolean) : [];
  /** @type {{passing: string[], failing: string[], pending: string[]}} */
  const groups = { passing: [], failing: [], pending: [] };

  for (const check of checks) {
    const name = checkName(check);
    const stateValue = typeof check.state === 'string' ? check.state.toUpperCase() : null;
    const conclusion = typeof check.conclusion === 'string' ? check.conclusion.toUpperCase() : null;
    const status = typeof check.status === 'string' ? check.status.toUpperCase() : null;

    if (stateValue) {
      // StatusContext (legacy commit status)
      if (FAIL_SET.has(stateValue)) groups.failing.push(name);
      else if (stateValue === 'SUCCESS') groups.passing.push(name);
      else groups.pending.push(name);
      continue;
    }

    if (status && status !== 'COMPLETED') {
      groups.pending.push(name);
      continue;
    }

    if (conclusion && FAIL_SET.has(conclusion)) groups.failing.push(name);
    else if (conclusion && PASS_SET.has(conclusion)) groups.passing.push(name);
    else groups.pending.push(name);
  }

  return { total: checks.length, ...groups };
}

/**
 * @typedef {object} CiDecision
 * @property {'allow'|'block'} outcome
 * @property {'GREEN'|'RED'|'PENDING'|'NO_CHECKS'|'NO_PR'|'NO_PR_LINK'|'NO_HEAD'|'SKIPPED'} code
 * @property {string} reason       rỗng khi allow
 * @property {Record<string, unknown>|null} pr
 * @property {{sha: string|null, source: string, commentId: string|null}} head
 * @property {{total: number, passing: string[], failing: string[], pending: string[]}} checks
 * @property {string} note         ghi chú in kèm khi allow (vd: --no-ci)
 */

/**
 * Quyết định cổng CI.
 *
 * Thứ tự kiểm tra (dừng ở cái đầu tiên sai): `--no-ci` → có head chưa → có PR
 * nào để kiểm chưa → có PR khớp head chưa → có check đỏ → có check chưa xong /
 * head không có check nào → xanh.
 *
 * `mergeStateStatus` **được in ra nhưng không chặn** (quyết định của CTO trong
 * plan HYP-465): để nó chặn thì cổng phụ thuộc thời điểm merge queue (`BEHIND`,
 * `BLOCKED` đổi liên tục), trong khi điều kiện nghiệm thu chỉ nói CI + head
 * khớp. Đừng "sửa" thành chặn khi không có quyết định mới.
 *
 * `NO_CHECKS` bị chặn, không được coi là xanh: head chưa có check nào nghĩa là
 * **chưa ai kiểm head đó**, đúng trạng thái của HYP-464 nếu gate chạy sớm hơn
 * 30 giây. Repo không có CI thì dùng `--no-ci` một cách tường minh.
 *
 * @param {{headSha?: string|null, headSource?: string, headCommentId?: string|null,
 *          prs?: Array<Record<string, unknown>>, noCi?: boolean, headError?: string,
 *          checkedPrs?: Array<Record<string, unknown>>, noPrLink?: boolean}} [options]
 * @returns {CiDecision}
 */
export function decideCi(options = {}) {
  const { headSha = null, prs = [], noCi = false, checkedPrs = prs, noPrLink = false } = options;
  const head = {
    sha: headSha ? String(headSha).toLowerCase() : null,
    source: options.headSource ?? 'none',
    commentId: options.headCommentId ?? null,
  };
  const empty = { total: 0, passing: [], failing: [], pending: [] };

  if (noCi) {
    return {
      outcome: 'allow',
      code: 'SKIPPED',
      reason: '',
      pr: null,
      head,
      checks: empty,
      note: '--no-ci: đã bỏ qua kiểm tra CI — chỉ dùng cho repo không có CI/PR',
    };
  }

  if (!head.sha) {
    return {
      outcome: 'block',
      code: 'NO_HEAD',
      reason:
        options.headError ||
        'không xác định được head để kiểm CI: verdict và comment bàn giao đều không ghi `Head SHA:` — thêm dòng đó, hoặc dùng --no-ci nếu repo không có CI',
      pr: null,
      head,
      checks: empty,
      note: '',
    };
  }

  if (noPrLink) {
    return {
      outcome: 'block',
      code: 'NO_PR_LINK',
      reason:
        'không có PR nào được nêu trong comment của issue, nên không có bằng chứng CI cho head này — dán link PR vào comment (hoặc --pr <n|url>), hoặc --no-ci nếu repo không có PR/CI',
      pr: null,
      head,
      checks: empty,
      note: '',
    };
  }

  const pr = findPrForHead(prs, head.sha);
  if (!pr) {
    const checked = Array.isArray(checkedPrs) ? checkedPrs.filter(Boolean) : [];
    const seen =
      checked.length > 0
        ? `đã kiểm ${checked.length} PR: ${checked
            .map(
              (candidate) =>
                `#${candidate.number ?? '?'} head ${String(candidate.headRefOid ?? '(không rõ)').toLowerCase()}`,
            )
            .join(', ')}`
        : 'chưa kiểm được PR nào';
    return {
      outcome: 'block',
      code: 'NO_PR',
      reason: `không tìm thấy PR nào có head ${head.sha} — ${seen} — gate không có bằng chứng CI cho head này (dùng --pr <n|url> khi comment nêu nhiều PR, hoặc --no-ci nếu repo không có PR/CI)`,
      pr: null,
      head,
      checks: empty,
      note: '',
    };
  }

  const checks = summarizeRollup(pr.statusCheckRollup);
  const prLabel = `PR #${pr.number ?? '?'}${pr.url ? ` (${pr.url})` : ''}`;
  const mergeState = String(pr.mergeStateStatus ?? '').toUpperCase();

  if (checks.failing.length > 0) {
    return {
      outcome: 'block',
      code: 'RED',
      reason: `${prLabel} có ${checks.failing.length} check đỏ trên head ${head.sha}: ${checks.failing.join(', ')}`,
      pr,
      head,
      checks,
      note: '',
    };
  }

  if (checks.total === 0) {
    return {
      outcome: 'block',
      code: 'NO_CHECKS',
      reason: `${prLabel} chưa có check nào trên head ${head.sha} — CI chưa có kết quả thì chưa được ghi done`,
      pr,
      head,
      checks,
      note: '',
    };
  }

  if (checks.pending.length > 0) {
    return {
      outcome: 'block',
      code: 'PENDING',
      reason: `${prLabel} còn ${checks.pending.length} check chưa xong trên head ${head.sha}: ${checks.pending.join(', ')}`,
      pr,
      head,
      checks,
      note: '',
    };
  }

  return {
    outcome: 'allow',
    code: 'GREEN',
    reason: '',
    pr,
    head,
    checks,
    note:
      `${prLabel}: ${checks.passing.length}/${checks.total} check xanh trên head ${head.sha}` +
      (mergeState ? ` (mergeStateStatus: ${mergeState} — chỉ báo, không chặn)` : ''),
  };
}
