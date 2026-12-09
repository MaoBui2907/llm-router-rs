#!/usr/bin/env bash
# Dựng prototype v2 từ các mảnh. Không cần Node, không cần network.
#
#   ./build.sh
#
# Sinh ra 2 file, cả hai đều mở được bằng file:// :
#   index.html       — bản thường, tham chiếu vendor/*.css|js (dùng khi review trong repo)
#   standalone.html  — y hệt nhưng nhúng vendor + css + js vào một file duy nhất
#                      (để đính kèm vào issue/PR, người review tải 1 file là xem được)
set -euo pipefail
cd "$(dirname "$0")"

cat _parts/00.html _parts/01.html _parts/02.html _parts/03.html \
    _parts/04.html _parts/05.html > index.html

# Nhúng asset: thay <link>/<script src> bằng nội dung thật, đúng thứ tự.
python3 - <<'PY'
import re, pathlib
html = pathlib.Path('index.html').read_text()

def inline_css(m):
    return '<style>\n' + pathlib.Path(m.group(1)).read_text() + '\n</style>'

def inline_js(m):
    return '<script>\n' + pathlib.Path(m.group(1)).read_text() + '\n</script>'

html = re.sub(r'<link rel="stylesheet" href="([^"]+)">', inline_css, html)
html = re.sub(r'<script src="([^"]+)"></script>', inline_js, html)
pathlib.Path('standalone.html').write_text(html)
PY

# Kiểm nhanh: bản standalone không được còn tham chiếu file ngoài nào.
python3 - <<'PY'
import re, sys, pathlib
html = pathlib.Path('standalone.html').read_text()
bad = [m.group(0) for m in re.finditer(r'<(?:link|script)[^>]+(?:href|src)="[^"]*"', html)
       if not re.search(r'="(?:data:|#)', m.group(0))]
if bad:
    print('build.sh: standalone.html vẫn còn tham chiếu file ngoài:', bad[:3], file=sys.stderr)
    sys.exit(1)
PY

printf '%8s  index.html\n' "$(wc -c < index.html)"
printf '%8s  standalone.html\n' "$(wc -c < standalone.html)"
