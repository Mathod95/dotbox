"""Valide des propositions blue/green d'une page de la doc.

python3 tools/apply_prop.py tools/site/docs/<page>.html <n>...

Pour chaque numéro: retire les encadrés prop-old, garde le contenu des
encadrés prop-new (sans l'encadré, sans les <ins> ni data-date). Ne sert pas
pour la page CLI, où les propositions sont dans les données (prop, was).
"""
import re
import sys


def span(s, i):
    tag = re.match(r'<(\w+)', s[i:]).group(1)
    depth = 0
    for t in re.finditer(r'<(/?)%s\b[^>]*>' % tag, s[i:]):
        depth += -1 if t.group(1) else 1
        if depth == 0:
            return i + t.end(), tag
    raise SystemExit('unbalanced')


def apply(s, n):
    k = 0
    while True:
        m = re.search(r'<(\w+)\b[^>]*class="prop-old[^"]*"[^>]*data-prop="%s"[^>]*>' % re.escape(n), s)
        if not m:
            break
        e, _ = span(s, m.start())
        a = m.start()
        while a > 0 and s[a - 1] in ' \t':
            a -= 1
        if s[e:e + 1] == '\n':
            e += 1
        s = s[:a] + s[e:]
        k += 1
    while True:
        m = re.search(r'<(\w+)\b[^>]*class="prop-new[^"]*"[^>]*data-prop="%s"[^>]*>' % re.escape(n), s)
        if not m:
            break
        e, tag = span(s, m.start())
        inner = re.sub(r'</?ins>', '', s[m.end():e - len('</%s>' % tag)])
        if tag == 'div':
            inner = inner.strip('\n')
            a = m.start()
            while a > 0 and s[a - 1] in ' \t':
                a -= 1
            s = s[:a] + inner + s[e:]
        elif tag in ('li', 'p', 'tr', 'td'):
            # L'élément porte lui-même la classe: on ne retire que la classe, data-prop et data-date.
            open_tag = re.sub(r'\s*class="prop-new[^"]*"', '', m.group(0))
            open_tag = re.sub(r'\s*data-(prop|date)="[^"]*"', '', open_tag)
            body = re.sub(r'</?ins>', '', s[m.end():e])
            s = s[:m.start()] + open_tag + body + s[e:]
        else:
            s = s[:m.start()] + inner + s[e:]
        k += 1
    if k == 0:
        raise SystemExit('no prop %s' % n)
    return s


f = sys.argv[1]
s = open(f).read()
for n in sys.argv[2:]:
    s = apply(s, n)
s = re.sub(r'(?m)^[ \t]+$', '', s)
open(f, 'w').write(s)
