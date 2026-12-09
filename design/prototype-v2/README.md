# Prototype v2 — HYP-416

Mở **`standalone.html`** (một file, asset nhúng sẵn) hoặc **`index.html`** bằng trình duyệt — không cần server, không cần mạng.

Hợp đồng thiết kế + bảng component + 5 luồng: **`docs/ui-v2.md`**.

```
./build.sh   # _parts/*.html  →  index.html + standalone.html
./check.sh   # đo AC-1..AC-4, exit 1 nếu vi phạm
```
