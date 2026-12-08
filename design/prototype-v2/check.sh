#!/usr/bin/env bash
# Kiểm AC của HYP-416 trên prototype v2. Không cần server, không cần browser.
#   ./check.sh          → in số đo, exit 1 nếu vi phạm
set -uo pipefail
cd "$(dirname "$0")"
fails=0
ok()   { printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad()  { printf '  \033[31mFAIL\033[0m %s\n' "$1"; fails=$((fails+1)); }
h()    { printf '\n%s\n' "$1"; }

h 'AC-1 · không tải gì từ ngoài (mở bằng file:// vẫn đủ ảnh/CSS/JS)'
ext=$(python3 - <<'PY'
import re, pathlib
html = pathlib.Path('index.html').read_text()
pats = [r'<(?:link|script|img|iframe|source|video|audio)\b[^>]*\b(?:href|src)="(?!data:|#)([^"]*)"',
        r'url\(\s*["\']?(?!data:)([^)"\']+)',
        r'@import\s+["\']([^"\']+)']
hits = []
for p in pats:
    for m in re.finditer(p, html, re.I):
        v = m.group(1).strip()
        if v.startswith(('vendor/', 'theme.css', 'app.js')):
            continue          # asset nội bộ, có trong repo
        hits.append(v)
print('\n'.join(sorted(set(hits))))
PY
)
[ -z "$ext" ] && ok '0 asset ngoài (chỉ vendor/*, theme.css, app.js)' || bad "asset ngoài: $ext"

if [ -f standalone.html ]; then
python3 - <<'PY' && ok 'standalone.html: mọi asset đã nhúng, 0 tham chiếu ngoài' || bad 'standalone.html còn tham chiếu ngoài'
import re, sys, pathlib
html = pathlib.Path('standalone.html').read_text()
bad = [m.group(0) for m in re.finditer(r'<(?:link|script|img|iframe)\b[^>]*\b(?:href|src)="[^"]*"', html, re.I)
       if not re.search(r'="(?:data:|#)', m.group(0))]
if bad:
    print('   ', bad[:3]); sys.exit(1)
PY
fi

h 'AC-1 · phủ màn'
screens=$(grep -o 'data-screen="[^"]*"' index.html | grep -v '…' | sort -u | wc -l)
[ "$screens" -ge 8 ] && ok "$screens màn có data-screen (issue yêu cầu 8)" || bad "chỉ $screens màn"

h 'AC-2 · 0 CSS tự viết ngoài token'
python3 - <<'PY' && ok 'theme.css: chỉ :root + khai báo custom property' || bad 'theme.css có selector/khai báo ngoài token'
import re, sys, pathlib
src = re.sub(r'/\*.*?\*/', '', pathlib.Path('theme.css').read_text(), flags=re.S)
selectors = [m.group(1).strip() for m in re.finditer(r'([^{}]*)\{', src)]
if selectors != [':root']:
    print('    selectors:', selectors); sys.exit(1)
body = re.search(r':root\s*\{(.*)\}', src, re.S).group(1)
decls = [l.strip() for l in body.split('\n') if l.strip()]
off = [d for d in decls if not d.startswith('--') and not re.match(r'^[\w"\',\s-]+;$', d)]
if off:
    print('    khai báo không phải custom property:', off); sys.exit(1)
print('    %d custom property, 0 selector khác' % len([d for d in decls if d.startswith('--')]))
PY
imp=$(grep -c '!important' theme.css || true)
[ "$imp" -eq 0 ] && ok 'theme.css: 0 !important' || bad "theme.css: $imp !important"

h 'AC-2 · 0 cơ chế JS tự chế trong markup'
n=$(grep -coE 'on(click|submit|change|load|input|keyup|keydown|focus|blur)=' index.html || true)
[ "$n" -eq 0 ] && ok '0 thuộc tính on*=' || bad "$n thuộc tính on*="
n=$(grep -co 'style="' index.html || true)
[ "$n" -eq 0 ] && ok '0 style=' || bad "$n style="
n=$(python3 -c "
import re,pathlib
src=re.sub(r'/\*.*?\*/','',pathlib.Path('app.js').read_text(),flags=re.S)
src=re.sub(r'^\s*//.*$','',src,flags=re.M)
print(len(re.findall(r'\b(?:window\.)?confirm\s*\(', src)))" )
[ "$n" -eq 0 ] && ok '0 lời gọi confirm() trong app.js (chỉ dialog của lib)' || bad "$n lời gọi confirm()"

h 'AC-2 · docs/ui-v2.md §4 ghi class literal, không dạng ghép'
python3 - <<'PY2' && ok 'mọi class trong bảng §4 có thật trong index.html, 0 dạng ghép' || bad 'bảng §4 có class không có thật / dạng ghép'
import re, sys, pathlib
doc = pathlib.Path('../../docs/ui-v2.md').read_text()
sec = doc[doc.index('## 4. Component lib'):doc.index('## 5. Năm luồng')]
rows = [l for l in sec.splitlines() if l.startswith('| **')]
tokens = set()
for r in rows:
    for m in re.finditer(r'`([a-z0-9-]+)`', r.split('|')[2]):
        tokens.add(m.group(1))
html = pathlib.Path('index.html').read_text()
present = set()
for m in re.finditer(r'class="([^"]*)"', html):
    present |= set(m.group(1).split())
missing = sorted(t for t in tokens if t not in present)
# chỉ soi các dòng bảng; phần văn xuôi có nhắc dạng ghép như một ví dụ sai
compound = sorted({m for r in rows for m in re.findall(r'`[a-z0-9-]+/[a-z0-9/]+`', r)})
if missing:
    print('    class không xuất hiện trong index.html:', missing); sys.exit(1)
if compound:
    print('    dạng ghép:', compound); sys.exit(1)
print('    %d class literal trong %d dòng bảng' % (len(tokens), len(rows)))
PY2

h 'AC-3 · 5 luồng bấm nút'
flows=$(grep -o 'data-flow="F[^"]*"' index.html | grep -v '…' | sort -u)
[ "$(printf '%s\n' "$flows" | wc -l)" -eq 5 ] && ok "5 luồng: $(printf '%s ' $flows)" || bad 'không đủ 5 luồng'

h 'AC-4 · license asset vendor'
python3 - <<'PY' || fails=$((fails+1))
import pathlib, re, sys
bd = pathlib.Path('vendor/bootstrap.min.css').read_text()[:300]
js = pathlib.Path('vendor/bootstrap.bundle.min.js').read_text()[:400]
hx = pathlib.Path('vendor/htmx.min.js').read_text()[:2000]
bad = False
v = re.search(r'v([\d.]+)', bd)
if not v or 'MIT' not in bd:
    print('  FAIL vendor/bootstrap.min.css thiếu header MIT/version'); bad = True
else:
    print('  ok   vendor/bootstrap.min.css — Bootstrap %s, MIT (header trong file)' % v.group(1))
v2 = re.search(r'v([\d.]+)', js)
if not v2 or 'MIT' not in js:
    print('  FAIL vendor/bootstrap.bundle.min.js thiếu header MIT/version'); bad = True
else:
    print('  ok   vendor/bootstrap.bundle.min.js — Bootstrap %s, MIT (header trong file)' % v2.group(1))
v3 = re.search(r'version:"([\d.]+)"', hx)
if not v3:
    print('  FAIL vendor/htmx.min.js không đọc được version'); bad = True
else:
    print('  ok   vendor/htmx.min.js — htmx %s, 0BSD (xem docs/ui-v2.md bảng license)' % v3.group(1))
sys.exit(1 if bad else 0)
PY

h 'Bảo mật · prototype không chứa secret thật'
python3 - <<'PY' && ok 'không có secret nào ngoài ký tự che ••••  /  placeholder XXXX' || bad 'có chuỗi giống secret thật'
import re, sys, pathlib
html = pathlib.Path('index.html').read_text()
# cho phép: key_id công khai (ck_xxxx) và placeholder XXXX; cấm chuỗi hex/base64 dài
bad = []
for m in re.finditer(r'(?:sk-[A-Za-z0-9_-]{6,}|ck_[A-Za-z0-9]{5,})', html):
    s = m.group(0)
    if s.startswith('ck_') and len(s) == 7:
        continue                       # key_id công khai, 4 ký tự
    if re.fullmatch(r'sk-lr-X{8,}', s):
        continue                       # placeholder
    bad.append(s)
if bad:
    print('   ', sorted(set(bad))[:5]); sys.exit(1)
print('    %d key_id công khai, 0 secret' % len(re.findall(r'ck_[a-z0-9]{4}\b', html)))
PY

printf '\n'
if [ "$fails" -eq 0 ]; then printf '\033[32mTẤT CẢ ĐẠT\033[0m\n'; exit 0; fi
printf '\033[31m%d mục KHÔNG ĐẠT\033[0m\n' "$fails"; exit 1
