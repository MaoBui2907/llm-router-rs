# CI/CD — cái gì được kiểm, ở đâu

Từ HYP-402 pipeline chia làm hai đường tách bẳn, mỗi đường làm **một** việc. Đổi lại
là mất một số lớp kiểm trước merge; tài liệu này ghi rõ lớp nào mất, kiểm tay ở đâu.

## Hai đường

| Đường | Trigger | Làm gì | Không làm gì |
|---|---|---|---|
| **PR** (`.github/workflows/ci.yml`) | `pull_request` **duy nhất** (mọi PR, kể cả từ fork), `concurrency: ci-${{ github.ref }}` + `cancel-in-progress: true` | `lint` = `fmt` + `clippy --all-targets -- -D warnings` và `test` = `cargo test --all-targets` chạy **song song**; `actionlint` + `docker compose config` + `image-tags.test.sh`; `issue-gate` test; secret scan | không `cargo build --release`, không docker build, không `docker compose up`, không push |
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

**Mục tiêu "PR ≤ 5 phút" gần đạt sau HYP-401** (5m28s ở run ấm cache, 7m02s ở run kế), và
không cần cắt thêm gate để đạt — xem mục "HYP-401 — tách `lint`/`test`" bên dưới. Trước HYP-401 thì mục tiêu đó không
đạt, và đó là quyết định có ý thức, không phải số đo sai cần sửa. Hai lý do:

1. `cargo test --all-targets` chiếm 6,4–7,8 phút trong run 8,5–10,2 phút. Đó là **toàn bộ**
   bộ integration test (proxy pass-through, SSE, quota, routing — 190 test trong `/tests`).
   CTO đã chốt **giữ `--all-targets`**: sau khi bỏ job `compose` và `smoke`, nó là lưới an toàn
   duy nhất còn lại. `cargo test --lib` chỉ mất ~11 s nhưng bỏ hẳn 190 test đó.
2. Run đầu tiên của một PR có cache lạnh (attempt 1 = 10m15s); attempt sau ấm hơn (8m29s).
   Con số ổn định trước HYP-401 là **~8,5–10 phút, 8,9–10,6 job-min**, phần lớn là `cargo test`.
   Sau khi tách job: **5m28s–7m02s, 7,9–9,8 job-min** (mục dưới).

### Một lần merge vào `main`

| | Before | After |
|---|---|---|
| Run | CI push [47834447702](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47834447702) (5 job) + CD [47836618657](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47836618657) (3 job) | CD only (2 job: `publish` + `prune`) |
| Wall | 11m45s + 2m42s | ~2,5 phút (đo trên CD cũ: `publish` 2m20s + `prune` 5s) |
| **job-min** | 16,83 + 2,75 = **19,58** | **≈2,4** |
| Test/smoke | test 6m16s + `build --release` 3m11s + `compose up` 4m45s + `smoke` 20s | **không có bước test nào** |

Đây là phần issue yêu cầu rõ nhất ("merge xong vào main thì chỉ build push") và là chỗ giảm
nhiều nhất: **19,6 → ~2,4 job-min**, tức bỏ hẳn ~17 job-min mỗi lần merge.

### HYP-401 — tách `lint`/`test` và `concurrency`

Ba thay đổi, mỗi thay đổi có số đo riêng:

1. **Dedupe một commit = một run.** `pull_request` là trigger duy nhất (bỏ `push:` ở HYP-402),
   nên 1 commit trên nhánh có PR sinh **đúng 1** run — trước đây là 2 (`push` + `pull_request`,
   cùng một việc, ~70 phút trong 232 phút của 20 run gần nhất là chạy trùng).
2. **`concurrency: {group: ci-${{ github.ref }}, cancel-in-progress: true}`.** Push commit thứ hai
   khi run trước còn chạy thì run cũ bị **cancel**, không còn hai run song song cho cùng một PR.
   Key là `github.ref` (`refs/pull/N/merge`) nên hai PR khác nhau không huỷ nhau.
3. **Tách `check` thành `lint` (fmt + clippy) và `test` (cargo test --all-targets) chạy song song.**
   Trước: một job nối tiếp `fmt 2s + clippy ~2,1 phút + test ~5,4–8,6 phút` → lỗi format phải chờ
   hết test mới biết. Sau: fmt/clippy xanh/đỏ trong ~2,1 phút, song song với test.

| Run PR | Trước tách job [47966901387](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47966901387) (`b000e9b8`) | Sau tách job 1 [47975525594](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47975525594) (`70eb1fb1`) | Sau tách job 2 [47976909785](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47976909785) (`ace7818f`) |
|---|---|---|---|
| Số job | 4 | **5** (`lint` + `test` tách ra) | **5** |
| Wall | 8m38s | **5m28s** | **7m02s** |
| **job-min** | **8,97** | **7,92** | **9,75** |
| `fmt + clippy + test` (nối tiếp) | 8m34s | — (đã tách) | — |
| `fmt + clippy` | — | **2m07s** | **2m24s** |
| `cargo test --all-targets` | — | **5m25s** | **7m00s** |
| `workflows` / `issue-gate` / `secret-scan` | 0m12s / 0m07s / 0m05s | 0m10s / 0m08s / 0m05s | 0m08s / 0m09s / 0m04s |

**Wall: 8m38s → 5m28s và 7m02s (−37% / −19%). job-min: 8,97 → 7,92 và 9,75.** Hai run cùng cấu
hình lệch nhau ~1,5 phút, gần như toàn bộ ở `cargo test` (5m25s vs 7m00s) — đó là dao động của
runner + mức ấm cache, không phải của việc tách job; `fmt + clippy` chỉ lệch 17 s. Cả hai run đều
**dưới 13 phút** (AC-3) và **dưới 8 phút** là con số ổn định thật của đường PR sau HYP-401.

Đánh đổi có thật: `target/` không còn dùng chung giữa clippy và test (mỗi job có cache riêng của
`Swatinem/rust-cache`, key theo job id), nên dependency graph được compile hai lần và job-min **có
thể** tăng (run 2: −1,05; run 3: +0,78 so với trước khi tách). Cái mua được là **tín hiệu sớm**: lỗi
fmt/clippy hiện trong ~2m20s thay vì sau 8m30s, và wall time không bao giờ bằng tổng hai job nữa.
Đó đúng là mục tiêu của mục 2 trong HYP-401 ("tách job để có tín hiệu sớm", đo wall time), nên
giữ nguyên; yêu cầu revert chỉ áp dụng nếu tách job làm **chậm hơn cả wall time** — số đo cho thấy
ngược lại.

Ước tính quota dùng run 2 và run 3 làm khoảng: **7,9–9,8 job-min/run PR** so với **9,0–10,1** trước
khi tách.

#### Ước tính quota/tháng

Repo private, mỗi phút job là quota của plan. Một vòng làm việc điển hình ~15 commit/PR:

| | Trước HYP-401 | Sau HYP-401 |
|---|---|---|
| Run/commit trên nhánh có PR | 1 (`pull_request`) | 1; thêm nữa là commit mới **cancel** run cũ |
| job-min/run | 9,0–10,1 | 7,9–9,8 |
| job-min/tháng (15 commit) | **≈135–152** | **≈119–147** |
| Run chạy trùng (20 run gần nhất trước HYP-401) | 7/20 SHA chạy 2 lần, ≈70 phút | 0 |

> Con số "after" của đường `main` lấy từ job `publish`/`prune` của pipeline cũ (cùng hai job,
> không đổi thân job) vì trigger `push` mới chưa chạy lần nào trên `main` tại thời điểm viết.
> Lần merge đầu tiên sẽ xác nhận bằng một run thật.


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
| Không có chuỗi dạng credential trong tree | ✅ `git grep -nE '(sk-[A-Za-z0-9]{20,}\|ghp_\|AKIA\|PRIVATE KEY)'` | — | cùng lệnh |
| **Image build được** (Dockerfile, `cargo build --release` trong builder stage, copy list) | ❌ **không** | ✅ build trong `cd.yml` — build đỏ là tín hiệu | `docker build -t llm-router:test .` |
| **`docker compose up` chạy được** | ❌ **không** (job `compose` đã xoá) | ❌ không | chạy tay sau deploy, xem dưới |
| **`/healthz`, `/readyz`, `HEALTHCHECK` = healthy** | ❌ không | ❌ không (job `smoke` đã xoá) | chạy tay sau deploy, xem dưới |
| **Schema WAL + 8 bảng + `VACUUM INTO` backup** | ❌ không | ❌ không | chạy tay sau deploy, xem dưới |
| Image không mang secret (`ROUTER_MASTER_KEY` trong config env / layer) | ❌ không | ❌ không | `docker inspect` tay, xem dưới |
| Retention `sha-*` (giữ 5) | — | ✅ job `prune` | `gh api /users/<owner>/packages/container/llm-router-rs/versions` |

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
| AC-3 "wall < 13 min" | Đạt ở cả trước và sau: 8m38s → **5m28s / 7m02s**. Mục tiêu 13 phút lấy từ head `3518474` của HYP-398, đã lạc hậu. |
| AC-4 "`docker compose up` (AC-4) … vẫn xanh" | Job `compose` **đã bị xoá** ở HYP-402 ("ưu tiên thời gian/credit CI > độ phủ gate"). HYP-401 **không** dựng lại; AC-4 được hiểu lại thành **các gate còn tồn tại** (`lint`, `test`, `workflows`, `issue-gate`, `secret-scan`) vẫn xanh và **không** bị nới (`|| true`, bỏ `-D warnings`, bỏ `--all-targets`). Muốn khôi phục lớp kiểm image thì đó là issue riêng. |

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
