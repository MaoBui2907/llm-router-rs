# CI/CD — cái gì được kiểm, ở đâu

Từ HYP-402 pipeline chia làm hai đường tách bẳn, mỗi đường làm **một** việc. Đổi lại
là mất một số lớp kiểm trước merge; tài liệu này ghi rõ lớp nào mất, kiểm tay ở đâu.

## Hai đường

| Đường | Trigger | Làm gì | Không làm gì |
|---|---|---|---|
| **PR** (`.github/workflows/ci.yml`) | `pull_request` (mọi PR, kể cả từ fork) | `fmt` + `clippy` + `cargo test --all-targets`; `actionlint` + `docker compose config` + `image-tags.test.sh`; `issue-gate` test; secret scan | không `cargo build --release`, không docker build, không `docker compose up`, không push |
| **main** (`.github/workflows/cd.yml`) | `push` lên `main`, hoặc tag `v*` | build + push image lên GHCR; prune `sha-*` cũ (giữ 5) | không test, không `docker compose up`, không smoke image |

`ci.yml` **không** còn `push: branches: ["**"]`. Trước đây một commit trên nhánh có PR sinh
**hai** run (một `push`, một `pull_request`) cho cùng một bằng chứng. Giờ `push` chỉ còn
`main` + `tags: v*`.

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

## Rủi ro đã biết

- **Lỗi chỉ lộ sau merge.** Dockerfile sai, `cargo build --release` lỗi (mà clippy không thấy),
  template askama thiếu, `HEALTHCHECK` hỏng, migration/WAL sai — tất cả chỉ hiện ở lần
  `cd.yml` chạy sau merge hoặc ở bước kiểm tay. Build trên `main` vẫn là một compile check
  cho release profile, nên lỗi compile vẫn bị bắt — chỉ là **sau** merge, không phải trước.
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
