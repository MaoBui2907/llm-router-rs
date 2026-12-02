# llm-router-rs

Custom LLM router — Rust core + admin dashboard (keys, quota, provider config). Docker deploy.

Router OpenAI-compatible tự kiểm soát: đúng model, đúng giá, **không chèn prompt**, body pass-through nguyên văn. Một binary, một container, SQLite (WAL) duy nhất — không Postgres/Redis/Node.

## Trạng thái

**Giai đoạn 0 — spec đã chốt, chưa có code.** Tài liệu là nguồn chuẩn cho Engineer:

| Tài liệu | Nội dung |
|---|---|
| [`docs/spec.md`](docs/spec.md) | Kiến trúc module, tech stack, luồng request (stream/non-stream), quyết định bảo mật, quota & cost, Docker |
| [`docs/schema.md`](docs/schema.md) | Kiểu/index/FK từng bảng, công thức cost, batching, retention |
| [`migrations/0001_init.sql`](migrations/0001_init.sql) | DDL thực thi được cho 8 bảng + 1 view |
| [`docs/api.md`](docs/api.md) | Endpoint proxy + admin, mã lỗi, header rate-limit/quota |
| [`docs/tasks.md`](docs/tasks.md) | Phân rã task T1→T7 với acceptance criteria kiểm chứng được |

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

## Dự kiến chạy (sau T1–T7)

```bash
cp .env.example .env      # điền ROUTER_MASTER_KEY + admin bootstrap
docker compose up -d
open http://localhost:8080   # đăng nhập admin
curl http://localhost:8080/v1/models -H "Authorization: Bearer sk-lr-..."
```

## License

MIT — xem [`LICENSE`](LICENSE). Không chứa code từ repo AGPL/GPL; các repo tham chiếu chỉ dùng để học ý tưởng thiết kế.
