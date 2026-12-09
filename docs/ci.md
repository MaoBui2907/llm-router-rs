# CI/CD — cái gì được kiểm, ở đâu

Từ HYP-402 pipeline chia làm hai đường tách bẳn, mỗi đường làm **một** việc. Đổi lại
là mất một số lớp kiểm trước merge; tài liệu này ghi rõ lớp nào mất, kiểm tay ở đâu.

## Hai đường

| Đường | Trigger | Làm gì | Không làm gì |
|---|---|---|---|
| **PR** (`.github/workflows/ci.yml`) | `pull_request` **duy nhất** (mọi PR, kể cả từ fork), `concurrency: ci-${{ github.ref }}` + `cancel-in-progress: true` | **5 job**, trong đó job `check` (`fmt + clippy + test`) chạy **nối tiếp** `cargo fmt --check` → `cargo clippy --all-targets -- -D warnings` → `cargo test --all-targets`; cộng `workflows` (`actionlint` + `docker compose config` + `image-tags.test.sh`), `issue-gate` test, `ui` (ui-gate tĩnh, ~2 s), `secret scan` | không `cargo build --release`, không docker build, không `docker compose up`, không push |
| **main** (`.github/workflows/cd.yml`) | `push` lên `main`, hoặc tag `v*` | build + push image lên GHCR; prune `sha-*` cũ (giữ 5) | không test, không `docker compose up`, không smoke image |

`ci.yml` **không có trigger `push:` nào** — chỉ `pull_request`. Hệ quả:

- **Merge vào `main` sinh đúng 1 workflow run**: `cd.yml` (build + push + prune). Không còn
  run `ci.yml` nào trên `main`, nên merge không chạy test/clippy/fmt.
- Một commit trên nhánh có PR sinh **đúng 1** run `pull_request` (trước đây: 1 `push` +
  1 `pull_request`, cùng một việc hai lần).
- **Không có gate nào chạy trên `main`.** Commit push thẳng lên `main`, hoặc merge tay phải
  resolve conflict, được publish mà không qua kiểm nào — chỗ kiểm là PR đã sinh ra nó. Tag
  release (`vX.Y.Z`) publish qua `cd.yml`, không qua `ci.yml`.

## Số đo thật (HYP-402, run có URL)

Không phải ước lượng: lấy từ `gh api …/actions/runs/<id>/jobs`, `job-min` = tổng thời gian
các job. `wall` = từ job đầu tiên bắt đầu tới job cuối cùng xong.

### Một run PR

| | Before [47823334221](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47823334221) | After [47853222230](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47853222230) attempt 1 | After attempt 2 (cache ấm) | **After khi bỏ `push`** [47860517950](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47860517950) |
|---|---|---|---|---|
| Số job | 5 | 4 | 4 | 4 |
| Wall | 8m34s | 10m15s | 8m29s | **9m43s** |
| **job-min** | **13,87** | **10,57** | **8,85** | **10,13** |
| `cargo test --all-targets` | 4m23s | 7m47s | 6m21s | 7m20s |
| `cargo clippy` | 1m27s | 2m09s | 1m47s | 2m02s |
| `cargo build --release` | 2m31s | — (đã bỏ) | — | — (đã bỏ) |
| `docker compose up` | 4m56s | — (đã bỏ) | — | — (đã bỏ) |

Run cuối (47860517950) là head sau khi bỏ trigger `push` khỏi `ci.yml`; 4 job, tất cả xanh,
chỉ `pull_request`. Nó xác nhận đường PR không đổi so với trước khi bỏ `push` (đúng: bỏ `push`
chỉ ảnh hưởng đường `main`).

**Mục tiêu "PR ≤ 5 phút" không đạt, và đó là quyết định có ý thức**, không phải số đo sai cần sửa.
HYP-401 có thử tách job để cải thiện và **đã revert** vì không hiệu quả (wall time không đổi,
job-min +26% — số đo ở mục "HYP-401" bên dưới). Hai lý do:

1. `cargo test --all-targets` chiếm 6,4–7,8 phút trong run 8,5–10,2 phút. Đó là **toàn bộ**
   bộ integration test (proxy pass-through, SSE, quota, routing — 190 test trong `/tests`).
   CTO đã chốt **giữ `--all-targets`**: sau khi bỏ job `compose` và `smoke`, nó là lưới an toàn
   duy nhất còn lại. `cargo test --lib` chỉ mất ~11 s nhưng bỏ hẳn 190 test đó.
2. Run đầu tiên của một PR có cache lạnh (attempt 1 = 10m15s); attempt sau ấm hơn (8m29s).
   Các run **1 job** đã đo đến 2026-12-08 nằm trong **6m04s–10m40s và 6,38–11,12 job-min**
   (8 run: `26743c64`, `04b4cda8`, `b000e9b8`, `1c366993`, `87207541`, `d7c3d45`, `c780973`,
   `3e0df90` — bảng ở mục HYP-401).
   Phần lớn là `cargo test`, biến thiên của riêng bước này đã là 4m26s–8m04s. Đây là **min–max của
   các run đã đo**, không phải dải cam kết: ngưỡng duy nhất được hứa là **< 13 phút** trên cấu hình
   1 job, và dải cần cập nhật khi có run nằm ngoài nó.

### Một lần merge vào `main`

| | Before | After |
|---|---|---|
| Run | CI push [47834447702](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47834447702) (5 job) + CD [47836618657](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47836618657) (3 job) | CD only (2 job: `publish` + `prune`) |
| Wall | 11m45s + 2m42s | ~2,5 phút (đo trên CD cũ: `publish` 2m20s + `prune` 5s) |
| **job-min** | 16,83 + 2,75 = **19,58** | **≈2,4** |
| Test/smoke | test 6m16s + `build --release` 3m11s + `compose up` 4m45s + `smoke` 20s | **không có bước test nào** |

Đây là phần issue yêu cầu rõ nhất ("merge xong vào main thì chỉ build push") và là chỗ giảm
nhiều nhất: **19,6 → ~2,4 job-min**, tức bỏ hẳn ~17 job-min mỗi lần merge.

### HYP-401 — `concurrency` và phép thử tách `lint`/`test` (đã revert)

**Giữ lại: dedupe + `concurrency`.**

1. **Dedupe một commit = một run.** `pull_request` là trigger duy nhất (bỏ `push:` ở HYP-402),
   nên 1 commit trên nhánh có PR sinh **đúng 1** run — trước đây là 2 (`push` + `pull_request`,
   cùng một việc; 7/20 SHA trong 20 run gần nhất chạy 2 lần, ~70 phút chạy trùng).
2. **`concurrency: {group: ci-${{ github.ref }}, cancel-in-progress: true}`.** Push commit thứ hai
   khi run trước còn chạy thì run cũ bị **cancel**. Key là `github.ref` (`refs/pull/N/merge`) nên
   hai PR khác nhau không huỷ nhau. Đo trực tiếp (3 commit liên tiếp trong 40 s):

   ```
   0251a57e pull_request 47978238515  completed success      # head cuối, chạy 1 lần
   c807697a pull_request 47978080853  completed cancelled
   58d4b645 pull_request 47978060472  completed cancelled
   f5f1b319 pull_request 47978050167  completed cancelled
   ```

   Đúng **1 run/commit**, không SHA nào 2 run, và run của commit cũ bị huỷ thay vì chạy tiếp.

**Đã thử và REVERT: tách `check` thành `lint` (fmt + clippy) và `test` chạy song song.**

HYP-401 yêu cầu tách job "để có tín hiệu sớm", kèm điều kiện *"nếu tách làm job chậm hơn do mất
cache thì revert và ghi số"*. Đo 3 run sau khi tách (xen kẽ, cùng máy runner `ubuntu-latest`, cache
full-match ở cả hai job — key `v0-rust-lint-…` và `v0-rust-test-…`):

| | 1 job nối tiếp (`check`) | 2 job song song (`lint` + `test`) |
|---|---|---|
| Run | [47965285945](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47965285945) `26743c64` · [47966901387](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47966901387) `b000e9b8` | [47975525594](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47975525594) `70eb1fb1` · [47976909785](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47976909785) `ace7818f` · [47978238515](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47978238515) `0251a57e` |
| Wall | 6m04s · 8m38s (**TB 7m21s**) | 5m28s · 7m02s · 9m01s (**TB 7m10s**) |
| **job-min** | 6,38 · 8,97 (**TB 7,68**) | 7,92 · 9,75 · 11,40 (**TB 9,69**) |
| `cargo clippy` | 1m20s · 1m49s | 1m46s · 2m09s · 2m04s |
| `cargo test --all-targets` | 4m26s · 6m28s | 5m09s · 6m46s · 8m26s |

Tám run **1 job** đã đo — đây mới là cấu hình được ship, nên đây là bằng chứng của AC-3 (không
phải 3 run của cấu hình tách phía trên). Danh sách này **không** gắn với head bàn giao: head đổi thì
thêm run, không đổi nhãn. [47965285945](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47965285945)
`26743c64` — **6m04s** / **6,38 job-min**; [47966901387](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47966901387)
`b000e9b8` — **8m38s** / **8,97 job-min**; [47980989205](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47980989205)
`04b4cda8` — wall **8m22s**, **8,75 job-min**, 4 job; [47982133017](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47982133017)
`1c366993` — wall **10m17s**, **10,58 job-min**, 4 job; [47984326656](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47984326656)
`87207541` — wall **10m39s**, **11,12 job-min**, 4 job (`cargo clippy` 2m13s +
`cargo test --all-targets` 8m04s); [47986812319](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47986812319)
`d7c3d45` — wall **8m58s**, **9,00 job-min**, 4 job; [47988214575](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47988214575)
`c780973` — wall **6m56s**, **7,27 job-min**, 4 job (`cargo clippy` 1m31s + `cargo test --all-targets` 5m07s);
[47991571001](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47991571001)
`3e0df90` — wall **10m40s**, **11,02 job-min**, 4 job (`cargo clippy` 2m12s + `cargo test --all-targets` 8m10s).
Cả tám đều xanh và đều **dưới ngưỡng 13 phút**, nhưng chúng cho
thấy biến thiên thật của `cargo test` trên cấu hình 1 job là **rộng hơn** dải 6–9 phút mà bảng trên
tóm tắt, và **cận trên thật cao hơn** dải đã ghi ở bản trước của tài liệu (8,8–10,6 job-min): run
`87207541` đẩy cận trên lên **11,12 job-min**. Cận dưới thật cũng thấp hơn bản trước: `26743c64`
= **6,38 job-min**, không phải 8,75 — bản trước chỉ dẫn 3 run cuối nên bỏ sót hai run nhanh nhất. Xác nhận việc revert không làm mất gate nào; đồng thời
là lý do **không** nên hứa một con số wall time cố định cho run PR — chỉ nên hứa "< 13 phút" và
job-min là **min–max của các run đã đo**, cập nhật khi có run nằm ngoài.

**Kết luận: wall time không cải thiện (7m10s vs 7m21s — chênh lệch nhỏ hơn dao động giữa hai run
cùng cấu hình), job-min tăng ~26%.** Nguyên nhân đúng như issue dự đoán: `Swatinem/rust-cache` key
theo job id, nên `lint` và `test` mỗi job compile lại dependency graph thay vì dùng chung `target/`.
Cái mua được chỉ là tín hiệu fmt/clippy sớm (~2m10s thay vì ~8m30s khi đỏ), nhưng trả bằng +2
job-min mỗi run PR — trên repo private, đó là quota thật. **Đã revert về 1 job `check`.**

Ghi chú phương pháp, để lần sau không kết luận sớm: hai run **đầu** sau khi tách (5m28s, 7m02s) trông
như thắng, vì chúng được so với một run baseline chậm (8m38s). Run thứ ba (9m01s) lật ngược kết luận.
Biến thiên của `cargo test` trên **cả hai** cấu hình là 4m26s–8m26s (gần gấp đôi), lớn hơn mọi hiệu
ứng của việc tách job — nên so sánh phải là **nhiều run mỗi bên** và dùng job-min (đại lượng ổn định
hơn wall time), không phải một cặp run.

#### Ước tính quota/tháng

Repo private, mỗi phút job là quota của plan. Một vòng làm việc điển hình ~15 commit/PR:

| | Trước HYP-401 | Sau HYP-401 (giữ 1 job + concurrency) |
|---|---|---|
| Run/commit trên nhánh có PR | 1 (`pull_request`), nhưng 7/20 run gần nhất chạy lại SHA đã kiểm | 1; commit mới **cancel** run cũ |
| job-min/run | 6,38–11,12 (8 run 1 job, đo đến 2026-12-08) | không đổi (cấu hình job giữ nguyên) |
| job-min/tháng (15 commit) | **≈96–167** + ~70 phút/tháng chạy trùng | **≈96–167**, không còn phần chạy trùng |

Phần tiết kiệm thật của HYP-401 nằm ở **việc bỏ run trùng** (dedupe + cancel), không phải ở việc
tách job: ~70 phút trên 20 run ≈ **30% quota CI** ở giai đoạn đo.

## Bảng "cái gì được kiểm, ở đâu"

| Thứ được kiểm | Tự động trước merge (PR) | Sau merge | Kiểm tay ở đâu |
|---|---|---|---|
| Format Rust | ✅ `cargo fmt --all -- --check` | — | `cargo fmt --check` |
| Lint / warning | ✅ `cargo clippy --all-targets -- -D warnings` | — | — |
| Unit + integration test (`tests/`) | ✅ `cargo test --all-targets` | — | `cargo test` |
| Cú pháp workflow | ✅ `actionlint` (container pin `1.7.12`) | — | `docker run --rm -v "$PWD:/repo" -w /repo rhysd/actionlint:1.7.12 -color .github/workflows/*.yml` |
| Compose file resolve được (`env_file`, `build: .`, `image:` interpolation) | ✅ `docker compose config -q` + grep `build: .` + assert image line | — | `docker compose -f docker-compose.yml config -q` |
| Tag scheme (`sha-*`, `main`/`latest`, semver, `push=true/false`) | ✅ `bash scripts/ci/image-tags.test.sh` | — | cùng lệnh, chỉ cần bash + git |
| `scripts/issue-gate.mjs` | ✅ `node --test scripts/issue-gate.test.mjs` | — | cùng lệnh |
| `scripts/review-gate.mjs` (cổng review trước PR, HYP-425) | ⚠️ chưa có job CI riêng — chạy tay | — | `node --test scripts/review-gate.test.mjs` |
| Hợp đồng UI tĩnh (`docs/ui-v2.md` AC-1: 0 handler inline, `theme.css` chỉ token, không stylesheet thứ hai, byte vendor khớp hash, không CDN, class có rule) | ✅ job `ui`: `node scripts/ci/ui-gate.mjs` + `node --test scripts/ci/ui-gate.test.mjs` (~2 s) | — | cùng lệnh |
| Không có chuỗi dạng credential trong tree | ✅ `git grep -nE '(sk-[A-Za-z0-9]{20,}\|ghp_\|AKIA\|PRIVATE KEY)'` | — | cùng lệnh |
| **Image build được** (Dockerfile, `cargo build --release` trong builder stage, copy list) | ❌ **không** | ✅ build trong `cd.yml` — build đỏ là tín hiệu | `docker build -t llm-router:test .` |
| **`docker compose up` chạy được** | ❌ **không** (job `compose` đã xoá) | ❌ không | chạy tay sau deploy, xem dưới |
| **`/healthz`, `/readyz`, `HEALTHCHECK` = healthy** | ❌ không | ❌ không (job `smoke` đã xoá) | chạy tay sau deploy, xem dưới |
| **Schema WAL + 8 bảng + `VACUUM INTO` backup** | ❌ không | ❌ không | chạy tay sau deploy, xem dưới |
| Image không mang secret (`ROUTER_MASTER_KEY` trong config env / layer) | ❌ không | ❌ không | `docker inspect` tay, xem dưới |
| Retention `sha-*` (giữ 5) | — | ✅ job `prune` | `gh api /users/<owner>/packages/container/llm-router-rs/versions` |

## Cổng review trước PR — `scripts/review-gate.mjs` (HYP-425)

Luật HYP-422: **không mở PR / không ghi `done` khi thiếu reviewer PASS trên đúng head SHA**.
`scripts/issue-gate.mjs` chỉ kiểm *loại reviewer* (CTO/CEO, QA khi `--allow-qa`) và **không**
kiểm head, nên một PASS cũ vẫn mở được cổng sau khi head đổi. `scripts/review-gate.mjs` là
cổng nghiêm ngặt cho `done`; `issue-gate.mjs` giữ nguyên hành vi cũ cho các status khác.

### Cách gọi

```bash
node scripts/review-gate.mjs done --issue <issue-id> \
  --reviewer <agent-id> [--reviewer <agent-id> ...] \
  [--code-author <id> ...] [--head <sha>] [--dry-run]
```

- `--reviewer <agent-id>` (lặp lại được, **bắt buộc**): reviewer hợp lệ theo dòng `Reviewer:`
  trong brief. Không có reviewer nào được hardcode — thiếu cờ này thì exit 2, không có đường lách.
- `--code-author <id>` (lặp lại được): người viết code. Mặc định cổng tự lấy `assignee_id`
  của issue khi assignee là agent. Verdict của người trong danh sách này bị chặn kể cả khi
  họ có trong `--reviewer` (không ai tự nghiệm thu phần mình viết).
- `--head <sha>`: head đang xét. Không truyền thì dùng `git rev-parse HEAD` của thư mục đang
  chạy; output luôn in `head đang xét: <sha> (nguồn: --head | git rev-parse HEAD)`. Không xác
  định được head → exit 2 (không đoán, không ghi).
- `--dry-run`: in quyết định, không ghi gì.

| Exit | Nghĩa | Có ghi trạng thái? |
|---|---|---|
| `0` | Qua cổng: verdict gần nhất là PASS của reviewer hợp lệ, không phải người viết code, trên đúng head | có, đúng **một** lần (trừ `--dry-run`) |
| `1` | Bị chặn — không gọi lệnh ghi nào | không |
| `2` | Không kết luận được: sai tham số, không đọc được comment/issue/head, hoặc platform từ chối lệnh ghi | không retry |

Mã quyết định in trên dòng đầu (`<code>→allow|block`):

| Code | Nghĩa |
|---|---|
| `NONE` | chưa có verdict nào |
| `UNVERIFIED` | verdict gần nhất do agent không nằm trong `--reviewer` |
| `SELF_REVIEW` | verdict do người viết code viết |
| `FAIL` | verdict gần nhất không phải `PASS` (`FAIL` hoặc `BLOCKED`) |
| `NO_HEAD_SHA` | verdict thiếu dòng `Head SHA:` → **không được tính** |
| `HEAD_MISMATCH` | PASS ghi `Head SHA` khác head đang xét (head đã đổi sau khi review) |
| `PASS` | đủ điều kiện |

Luật dùng verdict **gần nhất theo thời gian**, không phải "PASS gần nhất": một `FAIL`/`BLOCKED`
sau PASS khoá cổng, và một verdict của agent khác đăng sau PASS hợp lệ cũng khoá cổng (không
lặng lẽ bỏ qua). Verdict ghi sha ngắn (≥7 ký tự hex) được chấp nhận khi là tiền tố của head
đầy đủ.

### Định dạng verdict bắt buộc

```
## QA — PASS            (hoặc ## QA — FAIL / ## QA — BLOCKED; ## Duyệt CTO — PASS/FAIL)
Head SHA: <sha đầy đủ hoặc ≥7 ký tự hex>
Branch: <branch>
```

- `Head SHA:` là dòng **bắt buộc** (AC-1). Thiếu dòng này thì verdict không được tính và cổng
  chặn với `NO_HEAD_SHA`. Dòng phải bắt đầu ở đầu dòng (không nằm trong trích dẫn `>`); chấp
  nhận `**Head SHA:**`, backtick quanh sha, và chữ hoa/thường.
- Verdict phải là một heading ở đầu dòng (`##`…`######`), nhãn `CTO`/`QA`, gạch `—`/`–`/`-`;
  nhắc tới verdict trong câu văn hoặc trích dẫn không được tính.
- Reviewer phải kiểm trên **đúng head SHA của nhánh task**; verdict cũ trên head khác không
  mở được cổng.
- Cổng đọc comment bằng `multica issue comment list <id> --full --output json` (đọc cả reply,
  không fold thread đã resolve) — cùng lý do như `issue-gate.mjs` (HYP-354).

### Test

```bash
node --test scripts/review-gate.test.mjs   # 34 case, không mạng, không gọi multica thật
node --test scripts/issue-gate.test.mjs    # 36 case cũ — vẫn xanh
```

Mutation check đã chạy trên nhánh task: tắt từng lớp kiểm trong `scripts/lib/issue-gate.mjs`
thì test tương ứng đỏ (tắt so khớp head → 3 test đỏ; tắt bắt buộc `Head SHA` → 2 đỏ; tắt chặn
tự duyệt → 3 đỏ; tắt kiểm reviewer → 3 đỏ).

**Khoảng trống đã biết:** job `issue-gate` trong `.github/workflows/ci.yml` hiện chỉ chạy
`node --test scripts/issue-gate.test.mjs`. Đưa `scripts/review-gate.test.mjs` vào CI là thay
đổi `.github/workflows/ci.yml` — nằm ngoài phạm vi file được phép của HYP-425, cần CTO duyệt.

## Lớp kiểm đã bỏ — và cách kiểm tay thay thế

Ba lớp dưới đây từng chặn merge; giờ chúng **không** chặn gì. Bỏ là quyết định có ý thức
(credit/thời gian CI > độ phủ gate), nhưng phải chạy tay sau mỗi lần deploy image mới.

### 1. Boot container + health (`docker compose up`)

```bash
cp .env.example .env
sed -i "s|^ROUTER_MASTER_KEY=.*|ROUTER_MASTER_KEY=$(openssl rand -base64 32)|" .env
mkdir -p data && sudo chown -R 10001:10001 data
docker compose up -d --build
for i in $(seq 1 20); do
  curl -fsS http://127.0.0.1:8080/healthz && curl -fsS http://127.0.0.1:8080/readyz && break
  sleep 0.5
done
# HEALTHCHECK chỉ chạy sau interval đầu (15 s), nên poll tới khi healthy:
until [ "$(docker inspect --format '{{.State.Health.Status}}' "$(docker compose ps -q router)")" = healthy ]; do sleep 2; done
```

### 2. Schema + WAL + backup path

```bash
test -f ./data/router.db
docker compose exec -T router sqlite3 /data/router.db \
  "select name from sqlite_master where type='table' order by name"
docker compose exec -T router sqlite3 /data/router.db "pragma journal_mode"   # phải là wal
docker compose exec -T router sqlite3 /data/router.db "VACUUM INTO '/data/backup-manual.db'"
test -f ./data/backup-manual.db
```

Phải thấy đủ: `admin_session`, `admin_user`, `client_key`, `model_alias`, `provider`,
`quota_window`, `setting`, `usage_log`. Thiếu bảng nào → migration trong image sai.

### 3. Image không mang secret

```bash
image="ghcr.io/maobui2907/llm-router-rs:sha-<12 hex>"
docker inspect --format '{{range .Config.Env}}{{println .}}{{end}}' "$image" | grep -E '^ROUTER_MASTER_KEY=' && echo "LỖI: key trong image config"
docker history --no-trunc "$image" | grep -Eq 'ROUTER_MASTER_KEY|master_key|sk-[A-Za-z0-9]{20,}' && echo "LỖI: credential trong layer"
docker run --rm --entrypoint /bin/sh "$image" -c 'ls -l /app/.env /.env 2>/dev/null; echo done'
```

## Delta so với mô tả HYP-401

HYP-401 được viết **trước** HYP-402, nên ba mục AC của nó đã lỗi thời so với pipeline hiện tại.
Ghi lại đây để reviewer không đi tìm thứ đã bị bỏ có chủ ý:

| AC của HYP-401 | Trạng thái thực tế |
|---|---|
| AC-1 "thu `push` về `main` + `tags: [v*]`" | **Đã vượt yêu cầu**: HYP-402 bỏ **hẳn** trigger `push` khỏi `ci.yml` (quyết định CEO: merge vào `main` chỉ build + push). Trạng thái hiện tại chặt hơn AC-1 đòi. Phần còn thiếu của AC-1 là `concurrency` — đã thêm ở HYP-401. |
| AC-3 "wall < 13 min" | **Đạt**, đo trên chính cấu hình được bàn giao (1 job `check`, đã revert việc tách), **8 run 1 job** (danh sách không gắn với head bàn giao): `26743c64` 6m04s / 6,38 job-min; `b000e9b8` 8m38s / 8,97; [47980989205](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47980989205) `04b4cda8` = 8m22s / 8,75; [47982133017](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47982133017) `1c366993` = 10m17s / 10,58; [47984326656](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47984326656) `87207541` = 10m39s / 11,12; [47986812319](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47986812319) `d7c3d45` = 8m58s / 9,00; [47988214575](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47988214575) `c780973` = 6m56s / 7,27; [47991571001](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47991571001) `3e0df90` = 10m40s / 11,02. Mục tiêu 13 phút lấy từ head `3518474` của HYP-398, đã lạc hậu. **Không** dùng số của 3 run cấu hình đã-revert (5m28s / 7m02s / 9m01s) làm bằng chứng AC-3 — đó là số của cấu hình không ship. |
| AC-4 "`docker compose up` (AC-4) … vẫn xanh" | Job `compose` **đã bị xoá** ở HYP-402 ("ưu tiên thời gian/credit CI > độ phủ gate"). HYP-401 **không** dựng lại; AC-4 được hiểu lại thành **các gate đang có thật trên head này** — `check`, `workflows`, `issue-gate`, `secret-scan` (4 job; không có job tên `lint`/`test`, xem mục L1 ở trên) — vẫn xanh và **không** bị nới: không `\|\| true`, `-D warnings` còn, `--all-targets` còn. Muốn khôi phục lớp kiểm image thì đó là issue riêng. |

## Rủi ro đã biết

- **Lỗi chỉ lộ sau merge.** Dockerfile sai, `cargo build --release` lỗi (mà clippy không thấy),
  template askama thiếu, `HEALTHCHECK` hỏng, migration/WAL sai — tất cả chỉ hiện ở lần
  `cd.yml` chạy sau merge hoặc ở bước kiểm tay. Job `publish` có build release thật, nên lỗi
  compile vẫn bị bắt — chỉ là **sau** merge, không phải trước, và không có test nào chạy trên
  `main` để bắt lỗi hành vi.
- **Không có gate nào trên `main`.** `ci.yml` không có trigger `push:`, nên một commit push
  thẳng lên `main` (hoặc merge tay phải resolve conflict) được publish mà không qua fmt/clippy/
  test. Chỗ kiểm là PR sinh ra commit đó; nếu PR bị bỏ qua thì không có lớp nào thay thế.
- **Không có lớp chặn healthcheck/WAL tự động.** Một image build xanh vẫn có thể không boot
  được. Bước 1 và 2 ở trên là bắt buộc trước khi coi một deploy là tốt.
- **`git grep` secret scan không đọc trong image.** Nó chỉ đọc tree nguồn; phần "image có
  mang secret không" chỉ còn kiểm tay (bước 3).
- **Image chỉ được push khi commit là tip của `main`** (hoặc mang tag `vX.Y.Z`). Một commit
  rơi vào `main` mà không phải tip (ví dụ bị merge chồng liên tiếp) sẽ không sinh image;
  đó là chủ ý (hàng đợi image tránh trùng lặp), tip hiện tại luôn có image.
- **Phục hồi:** image lỗi đã push thì rollback bằng cách pin `sha-*` của commit trước
  (`ROUTER_IMAGE=…:sha-<12 hex>`); không cần xoá version vừa push, `prune` sẽ dọn.

## Vì sao `cd.yml` dùng `push` chứ không `workflow_run`

`workflow_run` chỉ fire khi workflow được nêu **có** một run trên đúng commit đó. Khi `ci.yml`
thôi chạy trên mọi nhánh, chuỗi đó không còn đường vào cho `main`. `push` là mô tả đúng
contract hiện tại: image build từ đúng tree vừa push, bằng chính file workflow tại commit đó.

Hệ quả: đã bỏ các assert `workflow_run.conclusion == 'success'` và `event == 'push'` (không
còn ý nghĩa), và `github.event.workflow_run.head_sha`/`head_branch` đổi thành
`github.sha`/`github.ref_name`. Việc "commit này là tip của `origin/main`" vẫn do
`scripts/ci/image-tags.sh` quyết từ commit graph, không từ tên nhánh.
