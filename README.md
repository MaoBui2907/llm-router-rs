# llm-router-rs

Custom LLM router — Rust core + admin dashboard (keys, quota, provider config). Docker deploy.

Router OpenAI-compatible tự kiểm soát: đúng model, đúng giá, **không chèn prompt**, body pass-through nguyên văn. Một binary, một container, SQLite (WAL) duy nhất — không Postgres/Redis/Node.

## Trạng thái

**T1 (nền tảng) đã xong** — crate, config fail-fast, SQLite pool + migration, crypto (AES-256-GCM/argon2id/KeyVerifyCache), `/healthz` + `/readyz`, Docker + CI. T2–T7 đang triển khai. Tài liệu là nguồn chuẩn cho Engineer:

| Tài liệu | Nội dung |
|---|---|
| [`docs/spec.md`](docs/spec.md) | Kiến trúc module, tech stack, luồng request (stream/non-stream), quyết định bảo mật, quota & cost, Docker |
| [`docs/providers.md`](docs/providers.md) | Preset 4 provider (OpenRouter/DeepSeek/Command Code/Ollama): `base_url`, `auth_kind`, header tĩnh, model gợi ý, luật `http` cho Ollama, cách nhập giá |
| [`docs/schema.md`](docs/schema.md) | Kiểu/index/FK từng bảng, công thức cost, batching, retention |
| [`migrations/0001_init.sql`](migrations/0001_init.sql) | DDL thực thi được cho 8 bảng + 1 view |
| [`docs/api.md`](docs/api.md) | Endpoint proxy + admin, mã lỗi, header rate-limit/quota |
| [`docs/tasks.md`](docs/tasks.md) | Phân rã task T1→T7 với acceptance criteria kiểm chứng được |
| [`docs/ci.md`](docs/ci.md) | CI/CD: cái gì được kiểm ở đâu, lớp kiểm đã bỏ và cách kiểm tay thay thế |

## Phạm vi MVP

1. Admin dashboard (login, CRUD provider/model-alias/client-key, quota + usage)
2. Key management — plaintext hiện **một lần**, lưu argon2id
3. Quota theo key — **credit USD (micro-USD)**, kỳ ngày/tháng UTC, ngưỡng cảnh báo
4. Provider config trên UI — upstream key **mã hoá at-rest** (AES-256-GCM), hiện 4 ký tự cuối
5. Chat proxy OpenAI-compatible: `/v1/chat/completions` (stream + non-stream), `/v1/models`, **pass-through body nguyên văn**
6. Usage log + cost mỗi request (token, cached token, cost, status, latency, ttft)
7. Docker: 1 image, `docker compose up`, volume SQLite, healthcheck

Ngoài phạm vi: semantic cache, multi-tenant, OAuth subscription, translation Claude/Gemini native, billing, HA.

## Cấu hình

Chỉ qua biến môi trường; **không commit secret**. Danh sách đầy đủ: [`docs/spec.md §5`](docs/spec.md). Biến bắt buộc:

```
ROUTER_MASTER_KEY   # 32 byte, base64 hoặc hex — khoá mã hoá upstream key at-rest
ROUTER_DB_PATH      # vd /data/router.db
```

Mất `ROUTER_MASTER_KEY` = phải nhập lại toàn bộ upstream key qua UI (ciphertext vẫn trong DB nhưng không đọc được). Backup khoá ở secret manager, **không** để chung trong volume SQLite.

## Chạy

```bash
cp .env.example .env                    # điền ROUTER_MASTER_KEY (+ admin bootstrap cho lần đầu)
mkdir -p data && sudo chown -R 10001:10001 data   # bind mount, container chạy uid 10001
docker compose up -d
curl -fsS localhost:8080/healthz   # {"status":"ok"} — không chạm DB
curl -fsS localhost:8080/readyz    # 200 khi SELECT 1 OK và master key đã nạp
```

Chạy trực tiếp không cần Docker:

```bash
cargo run --release            # cần ROUTER_MASTER_KEY + ROUTER_DB_PATH
cargo test                     # unit + integration (chạy binary thật trên cổng thật)
cargo clippy --all-targets -- -D warnings
```

Health: `GET /healthz` = liveness (không chạm DB); `GET /readyz` = `SELECT 1` + master key đã nạp, trả `503` kèm `reason: "db"|"crypto"`. Image chạy non-root (uid 10001), root filesystem read-only, chỉ `/data` ghi được.

SIGTERM → ngừng nhận kết nối mới, đóng pool trong tối đa 10 s (`stop_grace_period: 30s` trong compose, theo `docs/spec.md §8.1`).

### Dữ liệu & sao lưu

`./data` là **bind mount** vào `/data` trong container (`docs/spec.md §8.1`), nên DB nằm ngay trên host tại `./data/router.db` — kiểm schema bằng `sqlite3 ./data/router.db ".tables"` hoặc từ trong container.

SQLite chạy WAL, nên **không** copy file khi router đang chạy; backup bằng `VACUUM INTO` (image đã có sẵn `sqlite3`):

```bash
docker compose exec router sqlite3 /data/router.db "VACUUM INTO '/data/backup-$(date +%F).db'"
# file kết quả: ./data/backup-YYYY-MM-DD.db trên host
```

`ROUTER_MASTER_KEY` **không** nằm trong `./data` — cất ở secret manager. Mất khoá = ciphertext upstream key không đọc lại được (phải nhập lại qua UI). Khôi phục: `docker compose down`, thay `./data/router.db` bằng bản backup, `docker compose up -d`.

### Ollama trên máy host (hoặc LAN)

Router chạy trong container, nên `localhost` **trong container** không phải máy host. Ollama ở host
phải trỏ qua `host.docker.internal`:

1. Thêm vào service `router` trong `docker-compose.yml` (Linux cần dòng này; Docker Desktop đã có sẵn):

   ```yaml
   extra_hosts:
     - "host.docker.internal:host-gateway"
   ```

2. Tạo provider trên UI với `base_url = http://host.docker.internal:11434/v1`, `auth_kind = none`
   (ô key để trống → provider không cần auth).
3. `http` cho host này được phép **không** cần bật cờ, vì `host.docker.internal` nằm trong allowlist
   của `base_url` — so khớp **đúng tên** đó, không suffix (`docs/providers.md` §4.2). Ollama trên máy khác trong LAN thì
   dùng IP private literal, ví dụ `http://192.168.1.9:11434/v1`.

Ollama Cloud dùng `https://ollama.com/v1` (cần key). Preset `ollama` trong dropdown chỉ điền sẵn
`http://localhost:11434/v1` — sửa lại thành `host.docker.internal` khi chạy bằng Docker.

### Quy trình: cổng ghi trạng thái issue

`scripts/issue-gate.mjs` là đường **duy nhất** được phép ghi trạng thái kết thúc sau review: chạy khi định đóng issue bằng verdict PASS, đọc comment gốc + reply của issue để tìm verdict gần nhất, và với `done` thì từ chối nếu verdict đó là FAIL hoặc không do reviewer viết (status khác không bắt buộc verdict — workflow cần ghi `in_review` khi bàn giao và `in_progress` sau FAIL; `--require-verdict` để áp luật cho mọi status).
**`done` = PR xanh + head khớp verdict** (HYP-465): với status cần verdict, cổng đọc PR mà **comment của issue nêu link** (tối đa 5 PR, `gh pr view --repo <owner/repo>` nên không phụ thuộc thư mục đang đứng; `--pr <n|url>` để chỉ đúng PR) và từ chối khi không có link PR, verdict không ghi `Head SHA:` (head **chỉ** lấy từ chính comment verdict, không mượn của comment bàn giao), head của verdict không khớp head PR, PR còn check đỏ/chưa xong, hoặc không có check nào. `mergeStateStatus` chỉ được báo, không chặn. Repo không có CI thì phải nói rõ bằng `--no-ci` (in cảnh báo) — không có đường mặc định bỏ qua.
Ba mã exit: `0` = qua cổng (đã ghi, hoặc `--dry-run` không ghi), `1` = bị chặn (in lý do ra stderr, **không** ghi; gồm cả trường hợp không đọc được CI vì `gh` thiếu/chưa đăng nhập/lỗi mạng), `2` = lỗi gọi CLI/platform (sai tham số, đọc comment hỏng, JSON của `gh` hỏng, hoặc platform từ chối lệnh ghi — không retry).
Reviewer hợp lệ: CTO `b66756f8-9fea-4c67-8c5a-b63fa0de101b`, CEO `40648c92-8a5b-4b0d-b29e-5689ce73bed7`; verdict `## QA — PASS/FAIL` của agent QA chỉ tính khi thêm `--allow-qa`. Chi tiết: [`docs/issue-gate.md`](docs/issue-gate.md).

```bash
node scripts/issue-gate.mjs done --issue HYP-354 --dry-run           # xem quyết định, không ghi
node scripts/issue-gate.mjs done --issue HYP-354                     # ghi nếu qua cổng
node scripts/issue-gate.mjs done --issue HYP-354 --pr 59             # chỉ kiểm PR #59
node scripts/issue-gate.mjs done --issue HYP-354 --no-ci             # repo không có CI (in cảnh báo)
node --test scripts/issue-gate.test.mjs                              # test (chạy cả trong CI)
```

## Deploy từ GHCR

Mỗi lần push lên `main`, workflow `.github/workflows/cd.yml` build và push image lên
`ghcr.io/maobui2907/llm-router-rs`. Đó là **toàn bộ** việc nó làm: không test, không
`docker compose up`, không smoke image — cổng kiểm nằm ở PR (`ci.yml`), xem
[`docs/ci.md`](docs/ci.md). Đây **không** phải auto-deploy: không SSH, không secret deploy —
mỗi lần push chỉ để lại một image sẵn sàng để bạn pull về bằng tay.

**Một lần merge vào `main` = đúng một run `cd.yml`** (2 job: `publish` + `prune`, ≈2,5 phút,
≈2,4 job-min). `ci.yml` chỉ có trigger `pull_request`, nên merge không chạy lại fmt/clippy/test.
Hệ quả: **không có gate nào chạy trên `main`** — commit push thẳng lên `main` được publish mà
không qua kiểm. Chỗ kiểm là PR sinh ra nó.

Số đo thật (xem [`docs/ci.md § Số đo thật`](docs/ci.md) cho bảng đầy đủ + URL run):

| Đường | Trước HYP-402 | Sau HYP-402 | Sau HYP-401 |
|---|---|---|---|
| Một run PR | 8m34s, 13,87 job-min, 5 job | 8,5–10,2 phút, 8,9–10,6 job-min, 4 job ([47860517950](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47860517950): 9m43s, 10,13 job-min) | **6m04s–10m40s, 6,38–11,12 job-min, 4 job** (8 run 1 job đã đo: wall 6m04s/6,38 → 10m40s/11,02, job-min max 11,12 ở `87207541`; mới nhất `3e0df90` = 10m40s/11,02; danh sách không gắn với head) — cấu hình job không đổi; HYP-401 bỏ hẳn run trùng (xem dưới). Tách `lint`/`test` đã **thử và revert** vì wall time không đổi mà job-min +26% ([số đo](docs/ci.md)) |
| Một lần merge `main` | 11m45s CI (16,83 job-min) + 2m42s CD (2,75) = **19,58 job-min** | **≈2,5 phút, ≈2,4 job-min**, chỉ build + push | không đổi |

`ci.yml` có `concurrency: ci-${{ github.ref }}` + `cancel-in-progress: true` (HYP-401): commit mới
trên cùng PR huỷ run cũ, nên không còn trả tiền cho kết quả đã lạc hậu. Đó là chỗ tiết kiệm thật của
HYP-401 — ~30% quota CI từng bị đốt vào run trùng (7/20 SHA chạy 2 lần). Chi tiết số đo + luật bằng
chứng local-vs-CI: [`docs/ci.md`](docs/ci.md), [`docs/tasks.md`](docs/tasks.md).

> ⚠️ **Không còn lớp kiểm image trước merge.** Dockerfile, `HEALTHCHECK`, schema WAL và
> đường backup `VACUUM INTO` **không** được kiểm tự động nữa. Sau mỗi deploy phải chạy tay
> 3 bước trong [`docs/ci.md § Lớp kiểm đã bỏ`](docs/ci.md) — boot + healthcheck, schema/WAL/backup,
> và kiểm image không mang secret.

### Tag scheme

| Tag | Khi nào được tạo | Dùng để |
|---|---|---|
| `sha-<12 hex>` | commit **là tip của `main`** khi được push, hoặc tag `vX.Y.Z` trỏ vào nó | **pin/rollback** — bất biến; label `org.opencontainers.image.revision` giữ full SHA |
| `main`, `latest` | commit đó là tip của `origin/main` | chạy bản mới nhất của main |
| `X.Y.Z`, `X.Y` | push tag `vX.Y.Z` trỏ đúng commit đó | bản release; tag release **không** bao giờ nhận `latest` |

Tag không phải `vX.Y.Z` (`v1.2`, `vtest`): chỉ sinh tag `sha-*` và **không push** — tránh đốt
quota storage 500 MB của GHCR private. Push lên nhánh khác `main` không tạo run `cd.yml` nào.

### Pull trên host

Package là private, nên host cần một PAT (classic) tên **`GHCR_TOKEN`** với scope `read:packages`:

```bash
# tên biến là GHCR_TOKEN; giá trị lấy từ GitHub → Settings → Developer settings. Không commit.
echo "$GHCR_TOKEN" | docker login ghcr.io -u <github-user> --password-stdin
```

Chọn image qua `ROUTER_IMAGE` (compose đọc biến này, mặc định `llm-router:dev` khi không set):

```bash
export ROUTER_IMAGE=ghcr.io/maobui2907/llm-router-rs:main
docker compose pull
docker compose up -d
```

Đặt `ROUTER_IMAGE` trong shell (hoặc unit systemd) là đủ. **Không** đặt trong `.env`: file đó là
`env_file` của container, thêm biến vào là thay đổi bề mặt env của process đang chạy.

### Rollback

Rollback = chạy lại một `sha-*` cũ; không rebuild, không cần tag mới:

```bash
gh run list --workflow=CD --limit 5   # tìm run của bản đang tốt
gh run view <run-id> --log | grep -E 'ghcr\.io/.*(@sha256:|:sha-)'  # tag + digest của lần push đó
# hoặc suy tag từ commit, không cần log: sha-<12 hex đầu của head SHA>
gh run view <run-id> --json headSha -q .headSha
export ROUTER_IMAGE=ghcr.io/maobui2907/llm-router-rs:sha-<12 hex cũ>
docker compose pull && docker compose up -d
```

DB SQLite trong `./data` giữ nguyên khi đổi tag. Migration đã chạy bởi bản mới vẫn nằm trong DB —
rollback về bản cũ hơn schema hiện tại chỉ an toàn khi bản mới không đổi schema.

#### Riêng migration `0003` (key pool): rollback **bắt buộc** có snapshot

`0003_provider_keys.sql` **di chuyển dữ liệu**: mọi upstream key rời `provider.api_key_cipher`
sang bảng `provider_key`, và `provider.api_key_*` bị xoá về rỗng (trigger B2 cấm ghi lại). Vì vậy
với riêng bước này **không còn** đường "chỉ đổi `ROUTER_IMAGE` về `sha-*` cũ": binary cũ sẽ đọc
`provider.api_key_cipher = ''` và chết ngay khi boot:

```
migration 3 was previously applied but is missing in the resolved migrations
```

App tự tạo snapshot **trước** khi chạy `0003` (`VACUUM INTO`, `docs/routing.md §7.4`) — không phải
thao tác tay:

```
./data/backup/pre-migrate-0003-<YYYYMMDDTHHMMSS>.db    # giữ 2 bản gần nhất, bản cũ hơn bị xoá
```

Một lần boot trên volume đã ở schema cũ tạo **đúng một** file; boot lại không tạo thêm. Thư mục
`./data/backup` phải ghi được, nếu không app **dừng boot** thay vì migrate không có đường lùi.

Đường lùi đầy đủ:

```bash
docker compose down
ls -1 ./data/backup/pre-migrate-0003-*.db        # chọn bản ngay trước lần migrate hỏng
cp ./data/router.db ./data/router.db.broken      # giữ lại để điều tra, không bắt buộc
cp ./data/backup/pre-migrate-0003-<ts>.db ./data/router.db
rm -f ./data/router.db-wal ./data/router.db-shm   # WAL của DB mới không dùng được cho bản cũ
export ROUTER_IMAGE=ghcr.io/maobui2907/llm-router-rs:sha-<12 hex cũ>
docker compose pull && docker compose up -d
```

Snapshot là bản **trước** `0003`, nên nó khôi phục cả dữ liệu lẫn key: ciphertext cũ vẫn mã hoá
bằng AAD `<provider.uid>|api_key` như bản cũ mong đợi. Không có down-migration, và mọi thao tác
key/quota/usage phát sinh **sau** lần migrate đó sẽ mất — đó là đánh đổi có chủ ý để không tồn tại
hai nguồn secret (`docs/routing.md §7.4` mục 3).

### Kiến trúc: chỉ `linux/amd64`

Image hiện build **một kiến trúc duy nhất** là `linux/amd64`. Host x86_64 (gần như mọi VPS/
server Docker) không bị ảnh hưởng; **arm64 là gap đã biết** — Apple Silicon, Ampere, Graviton
chưa pull được image này (Docker sẽ báo `no matching manifest for linux/arm64`).

Lý do: build release Rust dưới QEMU arm64 chậm khoảng 10× (40–60 phút mỗi lần push `main`). Cách mở
rộng khi thực sự cần: thêm job build native trên `ubuntu-24.04-arm`, push bằng
`--provenance=false --output type=image,push-by-digest=true`, rồi merge manifest bằng
`docker buildx imagetools create`.

### Retention

Job `prune` chạy ngay sau mỗi lần push: chỉ giữ **5** version `sha-*` mới nhất, xoá phần cũ hơn.
Version mang tag `main`, `latest`, `X.Y.Z`, `X.Y` **không bao giờ** bị xoá — nên `latest` luôn trỏ
tới một image còn tồn tại. Số 5 đổi được qua `KEEP` trong `cd.yml` (env của workflow, không phải env
của container).

#### Dung lượng thực tế

Số đo **thật**, đọc từ manifest của image đang có trong registry (`sha-49d2b7cf5016`, digest
`sha256:2a665d8e…7340f`, push bởi CD run
[47075165775](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47075165775)):

| Layer | Nội dung (từ `history` của image config) | Byte |
|---|---|---|
| 1 | debian bookworm base | 28 247 960 |
| 2 | `apt-get install ca-certificates curl tini sqlite3` | 6 972 097 |
| 3 | `COPY target/release/llm-router` | 4 217 409 |
| — | config blob | 3 037 |
| | **Tổng (một version, `linux/amd64`)** | **39 440 503** ≈ **37,6 MiB** |

Con số này là **tổng dung lượng blob nén của một version trong registry** — đúng phần chiếm quota.
Nó **không** phải dung lượng đã giải nén trên đĩa sau khi pull (con số đó chưa đo; đo bằng
`docker image inspect --format '{{.Size}}'` trên host nếu cần).

Với `KEEP=5` + `main`/`latest`: nếu mỗi version có layer riêng hoàn toàn thì trần là
**5 × 37,6 ≈ 188 MiB**, cộng thêm mỗi tag release `X.Y.Z` (không bao giờ bị prune). Thực tế thấp
hơn đáng kể vì các version liên tiếp **dùng chung hai layer đầu** (28,2 MB base + 7,0 MB apt chỉ tồn
tại một lần); phần tăng thêm thật sự mỗi version chỉ là layer binary + config (~4,2 MB + 3 kB). Vẫn
dưới mức 500 MB của GHCR private free tier, nhưng **có trần** — đừng tăng `KEEP` mà không tính.

Đo lại bằng tay (không cần Docker, không cần quyền admin package):

```bash
TOKEN=$(gh auth token)          # cần scope đọc package private
BEARER=$(curl -fsS -u "<github-user>:$TOKEN" \
  "https://ghcr.io/token?scope=repository:maobui2907/llm-router-rs:pull&service=ghcr.io" \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["token"])')
curl -fsS -H "Authorization: Bearer $BEARER" \
  -H 'Accept: application/vnd.oci.image.manifest.v1+json' \
  "https://ghcr.io/v2/maobui2907/llm-router-rs/manifests/<digest>" \
  | python3 -c 'import json,sys; m=json.load(sys.stdin); print(m["config"]["size"]+sum(l["size"] for l in m["layers"]))'
```

Hai đường **không** dùng được, đừng thử lại: `gh api /users/<owner>/packages/container/<pkg>/versions`
trả `size_in_bytes: null` (GitHub không điền cho container), và endpoint billing `shared-storage`
đã trả **410**. Phải đi qua token exchange của registry như trên (một `Bearer $TOKEN` trực tiếp từ
PAT trả **403** — PAT không dùng trực tiếp được với ghcr.io).

### Mức bằng chứng của từng nhánh (đọc trước khi tin)

Pipeline này chạy thật, nhưng **không phải mọi nhánh đều đã được chứng kiến trên GitHub**. Ghi rõ
ở đây để không ai phải suy đoán. **Toàn bộ bảng dưới đo trên pipeline cũ** (`workflow_run`,
job `smoke`, `cargo build --release`) — giữ lại làm lịch sử, không phải mô tả CI hiện tại.

| Nhánh | Mức bằng chứng | Chi tiết |
|---|---|---|
| Push `main` xanh ⇒ push image | **Đã kiểm, thật** (pipeline cũ) | CD run [47075165775](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47075165775): 3 job xanh, image `sha-49d2b7cf5016` + `main` + `latest` |
| CI đỏ ⇒ **không** push | **Đã kiểm, thật** (pipeline cũ) | CI run [47078073363](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47078073363) `conclusion=failure` trên nhánh thử ⇒ CD run [47079016506](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47079016506) có được tạo nhưng **toàn bộ job `skipped`**, `version_count` của package giữ nguyên 1 |
| Tag `vX.Y.Z` ⇒ `X.Y.Z` + `X.Y`, **không** `latest` | **Đã kiểm, thật** (pipeline cũ, tag thử đã xoá) | Tag thử `v0.0.1` trên `49efd86`, CI run [47080359781](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47080359781) xanh ⇒ CD run [47081875771](https://github.com/MaoBui2907/llm-router-rs/actions/runs/47081875771) push đúng `0.0.1` + `0.0` + `sha-49efd860d2f0`, **không** có `main`/`latest`. Tag `v0.0.1` và version image thử đã được xoá; registry trở lại đúng 1 version |
| PR (kể cả từ fork) ⇒ không publish | **Đã kiểm, một phần** | `cd.yml` không có trigger `pull_request`, nên một PR **không** tạo run CD nào (cấu trúc, không phải suy luận). Chưa dựng PR từ **fork** thật |
| PR merge ⇒ image tự deploy | **Không có, theo chủ ý** | Không auto-deploy, không SSH, không secret deploy |

Một điều kiện **chưa** kiểm được và sẽ tự kiểm ở lần đầu tiên: tag `vX.Y.Z` phải trỏ vào commit
**đã có** trigger `tags: ["v*"]`. Tag trỏ vào commit cũ hơn sẽ **không** chạy workflow nào —
đó là hành vi của GitHub (dùng đúng file workflow tại commit được tag), không phải lỗi trong
`cd.yml`. Lần tag release đầu tiên hãy kiểm đúng 3 điều: run CD tồn tại, log `resolve image tags`
có `tag=X.Y.Z` + `tag=X.Y`, và **không** có `tag=latest`.

> **Trung thực về độ chín:** image build từ `main` là **bản dev**, chưa phải bản production. Nó
> chỉ thành bản production khi T7 (QA gate end-to-end) xong. Dùng cho môi trường thử nghiệm thì
> được; đừng coi `:latest` hôm nay là bản đã nghiệm thu.

## License

MIT — xem [`LICENSE`](LICENSE). Không chứa code từ repo AGPL/GPL; các repo tham chiếu chỉ dùng để học ý tưởng thiết kế.
