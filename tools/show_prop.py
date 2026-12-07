"""Affiche les encadrés d'une proposition blue/green.

python3 tools/show_prop.py <page> <n>    (page: le nom du fichier sans .html, ex. paths)
"""
import os
import re
import sys

page, n = sys.argv[1], sys.argv[2]
docs = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'site', 'docs')
s = open(os.path.join(docs, page + '.html')).read()
for m in re.finditer(r'<(\w+)\b[^>]*class="prop-(old|new)[^"]*"[^>]*data-prop="%s"[^>]*>' % re.escape(n), s):
    tag, i, depth = m.group(1), m.start(), 0
    for t in re.finditer(r'<(/?)%s\b[^>]*>' % tag, s[i:]):
        depth += -1 if t.group(1) else 1
        if depth == 0:
            k = i + t.end()
            break
    print('--- prop-' + m.group(2))
    print(s[i:k])
