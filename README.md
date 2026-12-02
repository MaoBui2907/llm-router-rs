# llm-router-rs

Custom LLM router — Rust core + admin dashboard (keys, quota, provider config). Docker deploy.

Router OpenAI-compatible tự kiểm soát: đúng model, đúng giá, **không chèn prompt**, body pass-through nguyên văn. Một binary, một container, SQLite (WAL) duy nhất — không Postgres/Redis/Node.

## Trạng thái

**T1 (nền tảng) đã xong** — crate, config fail-fast, SQLite pool + migration, crypto (AES-256-GCM/argon2id/KeyVerifyCache), `/healthz` + `/readyz`, Docker + CI.

**T2 (admin auth + CRUD provider/alias) đã xong** — login/session DB + CSRF + lockout, CRUD provider (upstream key mã hoá at-rest, hiện 4 ký tự cuối), 4 preset (DeepSeek/OpenRouter/Command Code/Ollama), provider **không cần key** (`auth_kind='none'`), header tĩnh, test kết nối, CRUD alias với 3 giá micro-USD/1M token. T3–T7 đang triển khai.

Tài liệu là nguồn chuẩn cho Engineer:

| Tài liệu | Nội dung |
|---|---|
| [`docs/spec.md`](docs/spec.md) | Kiến trúc module, tech stack, luồng request (stream/non-stream), quyết định bảo mật, quota & cost, Docker |
| [`docs/schema.md`](docs/schema.md) | Kiểu/index/FK từng bảng, công thức cost, batching, retention |
| [`migrations/0001_init.sql`](migrations/0001_init.sql) | DDL thực thi được cho 8 bảng + 1 view |
| [`docs/api.md`](docs/api.md) | Endpoint proxy + admin, mã lỗi, header rate-limit/quota |
| [`docs/providers.md`](docs/providers.md) | Preset 4 provider (OpenRouter/DeepSeek/Command Code/Ollama): `base_url`, `auth_kind`, header, luật `http` cho Ollama, cách nhập giá |
| [`docs/tasks.md`](docs/tasks.md) | Phân rã task T1→T7 với acceptance criteria kiểm chứng được |

## Phạm vi MVP

1. Admin dashboard (login, CRUD provider/model-alias/client-key, quota + usage)
2. Key management — plaintext hiện **một lần**, lưu argon2id
3. Quota theo key — **credit USD (micro-USD)**, kỳ ngày/tháng UTC, ngưỡng cảnh báo
4. Provider config trên UI — upstream key **mã hoá at-rest** (AES-256-GCM), hiện 4 ký tự cuối; **key tuỳ chọn** (Ollama/LM Studio local không cần key) + header tĩnh cho provider cần attribution (OpenRouter)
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

### Lần boot đầu tiên — tạo owner

Đặt `ROUTER_BOOTSTRAP_ADMIN_EMAIL` + `ROUTER_BOOTSTRAP_ADMIN_PASSWORD` (≥ 12 ký tự) trong `.env` rồi `docker compose up -d`. Chỉ dùng khi bảng `admin_user` còn rỗng; **xoá hai biến đó** sau lần boot đầu (log chỉ ghi tên biến, không ghi giá trị). Mật khẩu quá ngắn ⇒ container **exit 1** ngay, không boot với owner yếu.

Đăng nhập tại `http://localhost:8080/login`. Session lưu DB (`sha256(token)`), TTL `ROUTER_SESSION_TTL_HOURS`, cookie `HttpOnly; SameSite=Lax`, `Secure` khi `ROUTER_COOKIE_SECURE=1`. Sai 5 lần → khoá 15 phút.

Provider: `GET /providers` → tạo mới, nhập upstream key **một lần** (mã hoá AES-256-GCM, AAD = `<provider_uid>|api_key`); ô key để trống khi sửa = giữ nguyên ciphertext. `GET /providers/new` có dropdown **4 preset** — `deepseek` (mặc định), `openrouter`, `commandcode`, `ollama` — chỉ **điền sẵn** form, không tạo row và không có nhánh code nào rẽ theo tên preset (`docs/providers.md`). Tạo provider ngoài danh sách vẫn lưu bình thường.

Provider **không cần auth** (Ollama, LM Studio, vLLM local): để trống ô key ⇒ `auth_kind='none'`, router không gửi header `Authorization`. Tick **"xoá key"** để chuyển provider đang có key → không key. Hai trigger trong `migrations/0002_provider_auth_kind.sql` giữ bất biến: `none` ⇒ 3 cột key rỗng, `bearer` ⇒ cipher dạng `v1:` + last4/fingerprint khác rỗng.

Header tĩnh (OpenRouter `HTTP-Referer`/`X-Title`): ô "Header phụ", mỗi dòng `Tên: giá trị`; giá trị mã hoá per-value với AAD `<provider_uid>|header:<tên lowercase>`, giao diện chỉ hiện **tên** header. Để trống ô khi sửa = giữ nguyên bộ header đã lưu.

`Test kết nối` gọi `GET {base_url}/models` và trả `ok | unauthorized | unreachable`, **không** trả key. Với provider `bearer`, `ok` kèm cảnh báo *"provider trả /models công khai — key chỉ được kiểm khi gọi chat"*, vì OpenRouter và Command Code trả `/models` 200 khi không có key (`docs/providers.md §3.2`). Archive (không xoá) — bị chặn khi còn alias live.

**`base_url` và `http://`:** `https` bắt buộc với host công khai. `http://` được phép **không cần cờ** cho loopback (`localhost`, `127.0.0.1`, `[::1]`), `host.docker.internal` và IP private literal (`10/8`, `172.16/12`, `192.168/16`) — đủ cho Ollama local. Host công khai muốn `http://` phải bật `ROUTER_ALLOW_INSECURE_UPSTREAM=1`. Validate **không** resolve DNS. Ollama trong Docker: `base_url=http://host.docker.internal:11434/v1` + `extra_hosts: ["host.docker.internal:host-gateway"]` (bạn tự thêm vào compose, router không sửa compose của bạn).

Alias: `GET /models` → alias → provider + upstream model + 3 giá (input / cached input / output) theo **micro-USD cho 1 triệu token**; `cached input` để trống = dùng giá input, `0` = miễn phí.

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

## License

MIT — xem [`LICENSE`](LICENSE). Không chứa code từ repo AGPL/GPL; các repo tham chiếu chỉ dùng để học ý tưởng thiết kế.
