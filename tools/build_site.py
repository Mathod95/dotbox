#!/usr/bin/env python3
"""Construit les pages de Dotbox à partir des gabarits de tools/site/.

- tools/site/index.html : la homePage (accueil) ;
- tools/site/releases.html : la releasePage, données dans tools/site/releases.json ;
- tools/site/roadmap.html : Roadmap 1.0, l'ancienne roadmap (gabarit de la releasePage), données dans tools/site/roadmap.json,
  dans Travail, seulement dans le site local, à roadmap-1/ (D375) ;
- tools/site/roadmap-2.html : la Roadmap 2.0 (D364), le condensé de Devlog (D371), la page Roadmap du site à roadmap/ (D375) ;
- tools/site/docs/ : la documentation :
  layout.html (en-tête, barre de navigation à gauche, article, pied de page)
  et une page par fichier (basics.html, cli.html), découpée en sections
  <!-- LEDE -->, <!-- CONTENT -->, <!-- CSS --> et <!-- JS -->.

Sans option : le site GitHub Pages dans site/ (pages complètes, liens relatifs) :
  site/index.html, site/releases/, site/roadmap/, site/roadmap-1/ (local), site/devlog/, site/getting-started/<page>/
Publié par .github/workflows/pages.yml à chaque push sur main.

Aperçus en artefacts claude.ai (pages sans en-tête HTML, liens vers les autres artefacts) :
  --fragment FICHIER           l'accueil
  --releases-fragment FICHIER  les releases
  --roadmap-fragment FICHIER   la roadmap
  --docs-fragments DOSSIER     une page par page de documentation (basics.html, cli.html)
"""
import argparse
import html.parser
import json
import pathlib
import re
import shutil
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SITE = ROOT / "site"
SITE_SRC = ROOT / "tools" / "site"
HOME_TEMPLATE = SITE_SRC / "index.html"
# les logos des apps (D145), copiés tels quels dans site/icons/
ICONS = SITE_SRC / "icons"
# la démo de l'interface web (D148): les fichiers de web/ tels quels, avec une fausse API d'exemple
WEB = ROOT / "web"
UI_DEMO = SITE_SRC / "ui-demo"
RELEASES_TEMPLATE = SITE_SRC / "releases.html"
RELEASES_DATA = SITE_SRC / "releases.json"
ROADMAP_TEMPLATE = SITE_SRC / "roadmap.html"
ROADMAP_DATA = SITE_SRC / "roadmap.json"
ROADMAP2_TEMPLATE = SITE_SRC / "roadmap-2.html"  # Roadmap 2.0 (D364), le condensé de Devlog (D371)
DOCS_SRC = SITE_SRC / "docs"
DOCS_LAYOUT = DOCS_SRC / "layout.html"

# la documentation (D127, 23 novembre 2026): des sections, comme Getting Started, chacune titrée
# dans la barre de gauche, ses pages dans l'ordre. « Travail »: les pages de travail en français,
# seulement dans le site local (D125). « group »: un groupe repliable dans sa section, ouvert
# seulement sur une de ses pages (D128). FOLD_SECTIONS: une section dont le titre lui-même se
# replie, ouverte seulement sur une de ses pages (D174: Apps, une page par app, après Catalog).
FOLD_SECTIONS = {"Apps"}

DOCS = [
    {"slug": "basics", "name": "Basics", "dots": "BASICS", "section": "Getting Started"},
    {"slug": "prerequisites", "name": "Prerequisites", "dots": "PREREQUISITES", "section": "Getting Started"},
    {"slug": "installation", "name": "Installation", "dots": "INSTALL", "section": "Getting Started"},
    {"slug": "post-installation", "name": "Post-installation", "dots": "POST-INSTALL", "section": "Getting Started"},
    {"slug": "accessing-apps", "name": "Accessing Apps", "dots": "ACCESS", "section": "Getting Started"},
    {"slug": "update", "name": "Update", "dots": "UPDATE", "section": "Getting Started"},
    {"slug": "backup", "name": "Backup", "dots": "BACKUP", "section": "Backup / Restore"},
    {"slug": "restore", "name": "Restore & Migration", "dots": "RESTORE", "section": "Backup / Restore"},
    {"slug": "apps", "name": "Overview", "dots": "APPS", "section": "Catalog"},
    {"slug": "your-own-apps", "name": "Your own apps", "dots": "YOUR-APPS", "section": "Catalog"},
    {"slug": "prowlarr", "name": "Prowlarr", "dots": "PROWLARR", "section": "Apps"},
    {"slug": "radarr", "name": "Radarr", "dots": "RADARR", "section": "Apps"},
    {"slug": "qbittorrent", "name": "qBittorrent", "dots": "QBITTORRENT", "section": "Apps"},
    {"slug": "qui", "name": "qui", "dots": "QUI", "section": "Apps"},
    {"slug": "sonarr", "name": "Sonarr", "dots": "SONARR", "section": "Apps"},
    {"slug": "uptime-kuma", "name": "Uptime Kuma", "dots": "UPTIME-KUMA", "section": "Apps"},
    {"slug": "code-server", "name": "code-server", "dots": "CODE-SERVER", "section": "Apps"},
    {"slug": "jellyfin", "name": "Jellyfin", "dots": "JELLYFIN", "section": "Apps"},
    {"slug": "plex", "name": "Plex", "dots": "PLEX", "section": "Apps"},
    {"slug": "tautulli", "name": "Tautulli", "dots": "TAUTULLI", "section": "Apps"},
    {"slug": "jellystat", "name": "Jellystat", "dots": "JELLYSTAT", "section": "Apps"},
    {"slug": "tracearr", "name": "Tracearr", "dots": "TRACEARR", "section": "Apps"},
    {"slug": "autobrr", "name": "autobrr", "dots": "AUTOBRR", "section": "Apps"},
    {"slug": "maintainerr", "name": "Maintainerr", "dots": "MAINTAINERR", "section": "Apps"},
    {"slug": "wg-easy", "name": "wg-easy", "dots": "WG-EASY", "section": "Apps"},
    {"slug": "seerr", "name": "Seerr", "dots": "SEERR", "section": "Apps"},
    {"slug": "wizarr", "name": "Wizarr", "dots": "WIZARR", "section": "Apps"},
    {"slug": "vaultwarden", "name": "Vaultwarden", "dots": "VAULTWARDEN", "section": "Apps"},
    {"slug": "homarr", "name": "Homarr", "dots": "HOMARR", "section": "Apps"},
    {"slug": "syncthing", "name": "Syncthing", "dots": "SYNCTHING", "section": "Apps"},
    {"slug": "cli", "name": "CLI", "dots": "CLI", "section": "References"},
    {"slug": "api", "name": "API", "dots": "API", "section": "References"},
    {"slug": "web-ui", "name": "Web UI", "dots": "WEB-UI", "section": "References"},
    {"slug": "dotbox-yml", "name": "dotbox.yml", "dots": "DOTBOX.YML", "section": "References"},
    {"slug": "motd", "name": "MOTD", "dots": "MOTD", "section": "References"},
    {"slug": "schedule", "name": "Schedule", "dots": "SCHEDULE", "section": "References"},
    {"slug": "paths", "name": "Paths", "dots": "PATHS", "section": "References"},
    {"slug": "security", "name": "Security", "dots": "SECURITY", "section": "References"},
    {"slug": "renovate", "name": "Renovate", "dots": "RENOVATE", "section": "References"},
    {"slug": "journal", "name": "Journal", "dots": "JOURNAL", "section": "Travail"},
    {"slug": "devlog", "name": "Devlog", "dots": "DEVLOG", "section": "Travail"},
    {"slug": "cli-output", "name": "CLI Output", "dots": "CLI-OUTPUT", "section": "Travail"},
    {"slug": "en-vrac", "name": "En vrac", "dots": "EN-VRAC", "section": "Travail"},
    {"slug": "walkthrough", "name": "Walkthrough", "dots": "WALKTHROUGH", "section": "Travail"},
    {"slug": "auto-connect", "name": "Auto-connect", "dots": "AUTO-CONNECT", "section": "Travail"},
    {"slug": "template-apps", "name": "Template apps", "dots": "TEMPLATE-APPS", "section": "Travail"},
]

# artefacts claude.ai : les pages se répondent par leurs boutons
ARTIFACT_PAGE = "https://claude.ai/artifact/E5ByDHCb49shftFLzDTPbE"
ARTIFACT_RELEASE = "https://claude.ai/artifact/XpnuaqWpy7684cLAWuNEAd"
ARTIFACT_ROADMAP = "https://claude.ai/artifact/UxWsooQhdW7DtxpN4KpRw7"
ARTIFACT_DOCS = {
    "basics": "https://claude.ai/artifact/WPfzXWk2jWXWKbg2EFEMH9",
    "prerequisites": "https://claude.ai/artifact/VzSMUX2mPzRYozJpHxJBPo",
    "installation": "https://claude.ai/artifact/PYWicYHgqAF58DrKgsT79w",
    "post-installation": "https://claude.ai/artifact/7RCQm3P8QtJgXiezubksQ5",
    "update": "https://claude.ai/artifact/5YGzukkp3vmpCXCa3TWBQC",
    "accessing-apps": "https://claude.ai/artifact/XCLMhKPuuw8dN53WgeDbSY",
    "paths": "https://claude.ai/artifact/1hsUD8q5XEpjBEoqdxbtfh",
    "backup": "https://claude.ai/artifact/GMGiMWy3pVvZuLnz6g6mkM",
    "restore": "https://claude.ai/artifact/PZj8om1qDxRW4zcacLkQcS",
    "cli": "https://claude.ai/artifact/GZz8HJqNBqMgY65VygEe9x",
    "journal": "https://claude.ai/artifact/WE96WdBsdMnxaUejtN6BUk",
    "cli-output": "https://claude.ai/artifact/KxU39np5ruPo9QJ6ciEXTz",
}
BLANK = ' target="_blank" rel="noopener"'
# Les pages de travail, en français (D123, D125): dans le repo, mais seulement dans le site local
# (--private). Sur GitHub Pages, ni ces pages, ni les liens qui y mènent. Devlog, en anglais, est publié (D380).
PRIVATE = {"journal", "cli-output", "en-vrac", "walkthrough", "auto-connect", "template-apps"}
# les enregistrements asciinema bruts, pour la page Walkthrough en local (dans .gitignore)
PRIVATE_CASTS = pathlib.Path(__file__).resolve().parent / "site" / "private-casts"
REMOVED = set()


def links(page, urls, target):
    """Liens entre les pages : adresses des artefacts, ou liens relatifs sur le site."""
    for slug in REMOVED:
        # un lien vers une page de travail absente: on garde son texte, sans le lien
        k = "DOC_" + ukey(slug)
        page = re.sub(r'<a href="__' + k + r'__[^"]*"(?:__' + k + r'_TARGET__)?>(.*?)</a>', r"\1", page, flags=re.S)
        # un bouton de la bannière vers une page de travail (Journal, D375): retiré en entier
        page = re.sub(r'\n *<a class="ext" href="__' + k + r'__"(?:__' + k + r'_TARGET__)?>.*?</a>', "", page)
    for k, u in urls.items():
        page = page.replace("__" + k + "_TARGET__", target).replace("__" + k + "__", u)
    return page


def prop_pages():
    """Les pages qui ont des propositions blue/green: leur point de la barre de gauche en bleu.
    Les encadrés prop-old et prop-new, ou une commande de la page CLI avec prop: (D28)."""
    found = set()
    for d in DOCS:
        f = DOCS_SRC / (d["slug"] + ".html")
        if f.exists() and re.search(r'class="prop-(?:old|new)\b|\bprop: \d', f.read_text(encoding="utf-8")):
            found.add(d["slug"])
    return found


def spotted_count():
    """Le nombre d'apps repérées: les lignes du tableau Spotted apps de la page Apps."""
    text = (DOCS_SRC / "apps.html").read_text(encoding="utf-8")
    start = text.index('id="spotted"')
    body = text[text.index("<tbody>", start):text.index("</tbody>", start)]
    return body.count("<tr>")


def home(urls, target, title, template=HOME_TEMPLATE):
    page = (template.read_text(encoding="utf-8").replace("__TITLE__", title)
            .replace("__VERSION__", latest_version()).replace("__SPOTTED__", str(spotted_count())))
    return links(page, urls, target)


def latest_version():
    """La dernière version taguée (releases.json), sans le v: l'accueil et la démo la montrent."""
    for r in json.loads(RELEASES_DATA.read_text(encoding="utf-8"))["releases"]:
        if r.get("tagged"):
            return r["version"].lstrip("v")
    return ""


def releases(urls, target, title):
    data = json.dumps(json.loads(RELEASES_DATA.read_text(encoding="utf-8")), ensure_ascii=False).replace("</", "<\\/")
    icons = json.dumps({a["name"]: a["icon"] for a in catalog_apps(1) if a["icon"]}, ensure_ascii=False)
    page = (RELEASES_TEMPLATE.read_text(encoding="utf-8").replace("__DATA__", data).replace("__APP_ICONS__", icons)
            .replace("__TITLE__", title))
    return links(page, urls, target)


def roadmap(urls, target, title):
    data = json.dumps(json.loads(ROADMAP_DATA.read_text(encoding="utf-8")), ensure_ascii=False).replace("</", "<\\/")
    docs = json.dumps({d["slug"]: urls["DOC_" + ukey(d["slug"])] for d in DOCS})
    page = (ROADMAP_TEMPLATE.read_text(encoding="utf-8").replace("__DATA__", data).replace("__DOCURLS__", docs)
            .replace("__DOCBLANK__", "true" if target else "false").replace("__TITLE__", title))
    return links(page, urls, target)


# le logo d'une app quand son fichier ne porte pas son nom
APP_ICON = {"code-server": "vscode", "wg-easy": "wireguard"}


def catalog_apps(depth):
    """Les apps du catalogue (catalog/*.yml), leur nom tel que dans la doc et leur logo (D367)."""
    names = {d["slug"]: d["name"] for d in DOCS}
    up = "../" * depth
    apps = []
    for f in sorted((ROOT / "catalog").glob("*.yml")):
        slug = f.stem
        icon = APP_ICON.get(slug, slug)
        apps.append({"name": names.get(slug, slug),
                     "icon": up + "icons/" + icon + ".svg" if (ICONS / (icon + ".svg")).exists() else ""})
    return sorted(apps, key=lambda a: a["name"].lower())


# le core dans la Roadmap 2.0 et Devlog (D374): ce qu'installe dotbox init et ce que lit catalog/core/,
# le nom affiché et son logo (tools/site/icons/)
CORE_PARTS = [("Docker", "docker"), ("Traefik", "traefik"), ("Authelia", "authelia"), ("CrowdSec", "crowdsec"),
              ("CrowdSec plugin", "crowdsec"), ("rclone", "rclone")]


# les interfaces, par où on parle à Dotbox (D378): sans logo
INTERFACE_PARTS = [("API", ""), ("CLI", ""), ("Web UI", "")]


def named_parts(items, depth):
    """Des parties nommées, avec leur logo s'il existe dans tools/site/icons/."""
    up = "../" * depth
    return [{"name": n, "icon": up + "icons/" + i + ".svg" if i and (ICONS / (i + ".svg")).exists() else ""} for n, i in items]


def core_parts(depth):
    return named_parts(CORE_PARTS, depth)


# les sous-tâches de chaque app dans Devlog (D371): Lifecycle regroupe les siennes, puis Doc
# en français et en anglais, comme toute la page (D384): le bouton FR / EN de Devlog montre l'une ou l'autre
APP_LIFECYCLE = [("Installation", "Installation"), ("Configuration", "Configuration"), ("Suppression", "Removal")]


def bi(fr, en):
    """Un texte de Devlog en deux langues (D384), classes l-fr et l-en."""
    return fr if fr == en else '<span class="l-fr">' + fr + '</span><span class="l-en">' + en + "</span>"


def task_cards(items):
    """Des tâches repliables, ouvertes par défaut, le logo et le nom dans le titre, avec leurs sous-tâches:
    Lifecycle (installation, configuration, suppression) et Doc, la page refaite ou à créer d'après Template apps."""
    out = []
    slugs = {d["name"]: d["slug"] for d in DOCS}
    for a in items:
        img = '<img src="' + a["icon"] + '" alt="">' if a["icon"] else ""
        name = a["name"].replace("&", "&amp;")
        if a["name"] in slugs:
            link = '<a href="__DOC_' + ukey(slugs[a["name"]]) + '__">' + name + '</a>'
            what = bi("la page " + link + ", refaite", "the " + link + " page, redone")
        else:
            what = bi("la page " + name + ", à écrire", "the " + name + " page, to be written")
        sub = "".join('<li class="task" data-status="todo">' + bi(*t) + "</li>" for t in APP_LIFECYCLE)
        out.append('    <details class="app" open><summary>' + img + name + '</summary><div class="app-body">'
                   + '<details class="group" open><summary>' + bi("Cycle de vie", "Lifecycle") + '</summary><ul class="tasks">' + sub + '</ul></details>'
                   + '<ul class="tasks"><li class="task" data-status="todo">Doc<span class="what">' + what
                   + bi(" d'après ", " from ") + '<a href="__DOC_TEMPLATE_APPS__">Template apps</a></span></li></ul>'
                   + '</div></details>')
    return "\n".join(out)


def roadmap2(urls, target, title):
    apps = json.dumps(catalog_apps(1), ensure_ascii=False)
    core = json.dumps(core_parts(1), ensure_ascii=False)
    interfaces = json.dumps(named_parts(INTERFACE_PARTS, 1), ensure_ascii=False)
    page = (ROADMAP2_TEMPLATE.read_text(encoding="utf-8").replace("__APPS__", apps).replace("__CORE__", core)
            .replace("__INTERFACES__", interfaces)
            .replace("__TITLE__", title))
    return links(page, urls, target)


def ukey(slug):
    """Clé de lien d'une page : post-installation -> POST_INSTALLATION."""
    return slug.upper().replace("-", "_")


def manifest_image(app, service=None):
    """La ligne image: de catalog/<app>.yml, ou celle d'un de ses services (services: <service>:)."""
    f = ROOT / "catalog" / (app + ".yml")
    if not f.exists():
        return None
    lines = f.read_text(encoding="utf-8").splitlines()
    if service is None:
        found = [l.split(":", 1)[1].strip() for l in lines if l.startswith("image:")]
        return found[0] if found else None
    inside = block = False
    for l in lines:
        if l.startswith("services:"):
            inside = True
        elif inside and l and not l.startswith(" ") and not l.startswith("#"):
            inside = False
        elif inside and l.startswith("  ") and not l.startswith("   "):
            block = l.strip() == service + ":"
        elif inside and block and l.strip().startswith("image:"):
            return l.split(":", 1)[1].strip()
    return None


def images(text):
    """__IMAGE_<app>__ devient l'image de catalog/<app>.yml, __IMAGE_<app>:<service>__ celle d'un de
    ses services (Q141, D254): une page d'app suit son manifest, que Renovate met à jour, sans qu'on
    réécrive la version à la main."""
    def one(m):
        image = manifest_image(m.group(1), m.group(2))
        if not image:
            sys.exit(m.group(0) + ": no image in catalog/" + m.group(1) + ".yml")
        return image
    return re.sub(r"__IMAGE_([a-z0-9-]+)(?::([a-z0-9-]+))?__", one, text)


def check_images():
    """Une page d'app n'écrit jamais son image à la main (Q141): __IMAGE_<app>__ à la place.
    Seul l'ancien texte d'une proposition (encadré bleu, prop-old) garde sa version."""
    bad = []
    for f in sorted(DOCS_SRC.glob("*.html")):
        manifest = ROOT / "catalog" / (f.stem + ".yml")
        if not manifest.exists():
            continue
        body = manifest.read_text(encoding="utf-8")
        wanted = {}
        main = manifest_image(f.stem)
        if not main:
            continue
        wanted[main] = "__IMAGE_" + f.stem + "__"
        for svc in re.findall(r"^  ([a-z0-9-]+):\n(?:    .*\n)*?    image:", body.split("\nservices:", 1)[1] if "\nservices:" in body else "", re.M):
            img = manifest_image(f.stem, svc)
            if img:
                wanted[img] = "__IMAGE_" + f.stem + ":" + svc + "__"
        text, depth = f.read_text(encoding="utf-8"), []
        # une image du manifest écrite en dur, à n'importe quelle version (une page en retard aussi),
        # hors d'un encadré bleu (prop-old)
        repos = {i.rsplit(":", 1)[0]: w for i, w in wanted.items()}
        alts = "|".join(re.escape(r) for r in repos)
        for m in re.finditer(r"<div\b[^>]*>|</div>|(?<![\w/.-])(?:" + alts + r"):[A-Za-z0-9][\w.-]*", text):
            t = m.group(0)
            if t.startswith("</div"):
                if depth:
                    depth.pop()
            elif t.startswith("<div"):
                depth.append("prop-old" in t)
            elif not any(depth):
                bad.append(f.name + ": " + t + ": write " + repos[t.rsplit(":", 1)[0]] + ", the catalog gives the version")
    if bad:
        sys.exit("\n".join(bad))


def sections(text):
    """Découpe un fichier de page en {LEDE, CONTENT, CSS, JS}."""
    # __DOTBOX_VERSION__: la dernière version publiée, pour les exemples (le MOTD, D257)
    text = images(text).replace("__DOTBOX_VERSION__", latest_version())
    # __CATALOG_APP_CARDS__ et __CORE_CARDS__: une tâche repliable par app du catalogue et par partie du core,
    # ouverte (Devlog, D370, D374), les logos à un dossier de la racine, comme Devlog (D382)
    if "__CATALOG_APP_CARDS__" in text:
        text = text.replace("__CATALOG_APP_CARDS__", task_cards(catalog_apps(1)))
    if "__CORE_CARDS__" in text:
        text = text.replace("__CORE_CARDS__", task_cards(core_parts(1)))
    if "__INTERFACE_CARDS__" in text:
        text = text.replace("__INTERFACE_CARDS__", task_cards(named_parts(INTERFACE_PARTS, 1)))
    parts = re.split(r"<!-- (LEDE|CONTENT|CSS|JS) -->\n", text)
    return {parts[i]: parts[i + 1].strip("\n") for i in range(1, len(parts), 2)}


# le dossier d'une page de la doc dans le site: getting-started/<page>/, sauf Devlog, à la racine (D382)
ROOT_DOCS = {"devlog"}


def doc_dir(slug):
    return (slug if slug in ROOT_DOCS else "getting-started/" + slug) + "/"


# des liens de la barre de gauche vers une page hors de la doc, à la fin de leur section (D375)
NAV_EXTRA = {"Travail": [("Roadmap 1.0", "ROADMAP1")]}


def nav_extra(section):
    if REMOVED:
        return []  # le site public: Roadmap 1.0 n'y est pas (D375, D380)
    return ['        <li><a href="__' + k + '__"__' + k + '_TARGET__>' + n + "</a></li>" for n, k in NAV_EXTRA.get(section, [])]


def doc(slug, urls, target, title):
    """Une page de documentation : la mise en page commune, la barre de gauche et le contenu de la page."""
    i = [d["slug"] for d in DOCS].index(slug)
    page_def = DOCS[i]
    part = sections((DOCS_SRC / (slug + ".html")).read_text(encoding="utf-8"))
    nav = []
    section = None
    group = None
    props = prop_pages()
    for d in DOCS:
        key = "__DOC_" + ukey(d["slug"]) + "__"
        if d.get("group") != group or d["section"] != section:
            if group:
                nav.append("        </ul></details></li>")
            group = None
        if d["section"] != section:
            if section is not None:
                nav.extend(nav_extra(section))
                nav.append("      </ul>")
                if section in FOLD_SECTIONS:
                    nav.append("      </details>")
            section = d["section"]
            heading = '<h2>' + section.replace("&", "&amp;") + '</h2>'
            if section in FOLD_SECTIONS:
                # une section repliable: son titre ouvre et ferme la liste (D174)
                is_open = " open" if page_def["section"] == section else ""
                nav.append('      <details class="sec-fold"' + is_open + '><summary>' + heading + '</summary>')
            else:
                nav.append('      ' + heading)
            nav.append('      <ul class="nav">')
        if d.get("group") and d.get("group") != group:
            # un groupe repliable: ouvert seulement quand la page en cours en fait partie
            group = d["group"]
            is_open = " open" if page_def.get("group") == group else ""
            nav.append('        <li class="fold"><details' + is_open + '><summary class="grp">' + group.replace("&", "&amp;")
                       + '</summary><ul class="nav-sub">')
        li = '<li class="sub">' if group else "<li>"
        name = d["name"].replace("&", "&amp;")
        cls = ' class="has-prop"' if d["slug"] in props else ""
        if d["slug"] == slug:
            nav.append("        " + li + '<a href="' + key + '"' + cls + ' aria-current="page">' + name + '</a><ul class="toc" id="pageToc"></ul></li>')
        else:
            nav.append("        " + li + '<a href="' + key + '"' + cls + '__DOC_' + ukey(d["slug"]) + "_TARGET__>" + name + "</a></li>")
    if group:
        nav.append("        </ul></details></li>")
    nav.extend(nav_extra(section))
    nav.append("      </ul>")
    if section in FOLD_SECTIONS:
        nav.append("      </details>")
    pn = []
    if i > 0:
        p = DOCS[i - 1]
        pn.append('<a class="prev" href="__DOC_' + ukey(p["slug"]) + '__"__DOC_' + ukey(p["slug"]) + '_TARGET__><small>← Previous <kbd>p</kbd></small><b>' + p["name"] .replace("&", "&amp;") + "</b></a>")
    if i < len(DOCS) - 1:
        n = DOCS[i + 1]
        pn.append('<a class="next" href="__DOC_' + ukey(n["slug"]) + '__"__DOC_' + ukey(n["slug"]) + '_TARGET__><small><kbd>n</kbd> Next →</small><b>' + n["name"] .replace("&", "&amp;") + "</b></a>")
    page = (DOCS_LAYOUT.read_text(encoding="utf-8")
            .replace("__TITLE__", title.replace("&", "&amp;"))
            .replace("__H1__", page_def["name"].replace("&", "&amp;"))
            .replace("__SECTION__", page_def["section"].replace("&", "&amp;"))
            .replace("__DOTS__", page_def["dots"])
            .replace("__DOTS_ALL__", "|".join(d["dots"] for d in DOCS))
            .replace("__NAV__", "\n".join(nav))
            .replace("__LEDE__", part.get("LEDE", ""))
            .replace("__CONTENT__", part.get("CONTENT", ""))
            .replace("__PN__", '      <nav class="pn" aria-label="Pages">' + "".join(pn) + "</nav>" if pn else "")
            .replace("__PAGE_CSS__", part.get("CSS", ""))
            .replace("__PAGE_JS__", part.get("JS", "")))
    if slug == "devlog":
        # Devlog a son bouton dans la bannière (D375): lui allumé, pas Docs.
        # Le menu de gauche masqué par défaut, son propre réglage pour la touche m (D376)
        # sans le nom de sa section au-dessus du titre (D380)
        page = (page.replace('__GS_TARGET__ aria-current="page">Docs', '__GS_TARGET__>Docs')
                .replace('        <p class="crumb">' + page_def["section"] + '</p>\n', '', 1)
                .replace('<div class="layout">', '<div class="layout wide" data-wide-key="dotbox-wide-devlog" data-wide-default="1">', 1)
                .replace('__DOC_DEVLOG_TARGET__>Devlog', '__DOC_DEVLOG_TARGET__ aria-current="page">Devlog'))
    return links(page, urls, target)


def document(full):
    """Page complète à partir d'un fragment (le titre, les polices et le style vont dans <head>)."""
    cut = full.index('<div class="wrap">')
    return (
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n"
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1, viewport-fit=cover\">\n"
        + full[:cut] + "</head>\n<body>\n" + full[cut:] + "\n</body>\n</html>\n"
    )


def site_urls(depth):
    """Liens relatifs depuis une page située à `depth` dossiers de la racine du site."""
    up = "../" * depth
    urls = {"HOME": up or "./", "RELEASES": up + "releases/", "ROADMAP": up + "roadmap/", "ROADMAP1": up + "roadmap-1/", "GS": up + doc_dir(DOCS[0]["slug"])}
    for d in DOCS:
        urls["DOC_" + ukey(d["slug"])] = up + doc_dir(d["slug"])
    return urls


def artifact_urls():
    urls = {"HOME": ARTIFACT_PAGE, "RELEASES": ARTIFACT_RELEASE, "ROADMAP": ARTIFACT_ROADMAP, "ROADMAP1": ARTIFACT_ROADMAP, "GS": ARTIFACT_DOCS[DOCS[0]["slug"]]}
    for d in DOCS:
        urls["DOC_" + ukey(d["slug"])] = ARTIFACT_DOCS.get(d["slug"], "#")
    return urls


# ---------- la recherche (Q133): un index de ce qui est visible sur le site public, écrit à chaque
# construction. Ni le Journal ni les pages de travail, ni les blocs français masqués, ni les
# encadrés bleus (le texte qui part à la validation).
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"}
BLOCK = {"br", "p", "li", "td", "th", "tr", "dt", "dd", "div", "pre", "h1", "h2", "h3", "h4", "h5", "h6",
         "ul", "ol", "table", "summary", "details", "figcaption", "blockquote", "section", "article"}


class _Text(html.parser.HTMLParser):
    """Le texte visible d'un fragment de page, coupé à chaque titre h2 ou h3 qui a une ancre."""

    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.chunks = [["", "", []]]  # [ancre, titre, morceaux de texte]
        self.stack = []  # (balise, cachée)
        self.head = None

    def hidden(self):
        return any(h for _, h in self.stack)

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        hide = ("prop-old" in (a.get("class") or "").split()
                or tag in ("script", "style", "canvas", "svg"))
        if tag in ("h2", "h3") and a.get("id") and not self.hidden() and not hide:
            self.chunks.append([a["id"], "", []])
            self.head = tag
        if tag in BLOCK:
            self.handle_data(" ")
        if tag not in VOID:
            self.stack.append((tag, hide))

    def handle_endtag(self, tag):
        if tag in BLOCK:
            self.handle_data(" ")
        if tag == self.head:
            self.head = None
        for i in range(len(self.stack) - 1, -1, -1):
            if self.stack[i][0] == tag:
                del self.stack[i:]
                break

    def handle_data(self, data):
        if self.hidden():
            return
        if self.head:
            self.chunks[-1][1] += data
        else:
            self.chunks[-1][2].append(data)


def _clean(t):
    return re.sub(r"\s+", " ", t.replace("`", "")).strip()


def _js_str(src, start):
    """Une chaîne JavaScript entre guillemets doubles, à partir de son premier guillemet."""
    m = re.compile(r'"((?:[^"\\]|\\.)*)"').match(src, start)
    return (json.loads('"' + m.group(1).replace("\\'", "'") + '"'), m.end()) if m else ("", start)


def search_index():
    entries = []
    for d in DOCS:
        if d["slug"] in PRIVATE:
            continue
        part = sections((DOCS_SRC / (d["slug"] + ".html")).read_text(encoding="utf-8"))
        parser = _Text()
        parser.feed(part.get("LEDE", "") + "\n" + part.get("CONTENT", ""))
        url = doc_dir(d["slug"])
        for anchor, title, text in parser.chunks:
            text, title = _clean("".join(text)), _clean(title)
            if text or title:
                entries.append([d["name"], title, url + ("#" + anchor if anchor else ""), text])
        if d["slug"] == "cli":
            # les commandes sont dans les données de la page (GROUPS), pas dans son HTML
            src = (DOCS_SRC / "cli.html").read_text(encoding="utf-8")
            for m in re.finditer(r'\{ name: "([^"]+)", h: \[', src):
                h = re.compile(r'"(?:[^"\\]|\\.)*", "(?:[^"\\]|\\.)*", ').match(src, m.end())
                summary = _js_str(src, h.end())[0] if h else ""
                dm = re.compile(r'd: \{ en: ').search(src, m.end())
                desc = _js_str(src, dm.end())[0] if dm and dm.start() - m.end() < 4000 else ""
                entries.append(["CLI", "dotbox " + m.group(1), url + "#cmd-" + m.group(1).replace(" ", "-"),
                                _clean(summary + ". " + desc.replace("`", ""))])
    for r in json.loads(RELEASES_DATA.read_text(encoding="utf-8"))["releases"]:
        lines = [l["en"] for k in ("new", "changed", "fixed", "removed") for l in r.get(k, [])]
        name = "next" if r["version"] == "next" else r["version"]
        entries.append(["Releases", name + " · " + r["title"]["en"], "releases/#" + name, _clean(" ".join(lines))])
    rm = json.loads(ROADMAP_DATA.read_text(encoding="utf-8"))
    # l'ancienne Roadmap (Roadmap 1.0, D375): dans Travail, seulement dans le site local
    for st in (rm["stages"] if not REMOVED else []):
        lines = [f["en"] for f in rm["features"] if f["stage"] == st["id"]]
        entries.append(["Roadmap 1.0", st["name"]["en"], "roadmap-1/#stage-" + st["id"],
                        _clean(st["desc"]["en"] + " " + " ".join(lines))])
    return entries


def with_search(page, depth):
    """Le champ et la fenêtre de recherche, sur chaque page du site."""
    up = "../" * depth
    return page.replace("\n</body>", '\n<link rel="stylesheet" href="' + up + 'search.css">\n<script src="'
                        + up + 'search.js"></script>\n</body>', 1)


def site():
    check_images()
    if SITE.exists():
        shutil.rmtree(SITE)
    pages = {
        "index.html": home(site_urls(0), "", "Dotbox"),
        "releases/index.html": releases(site_urls(1), "", "Releases · Dotbox"),
        # la Roadmap 2.0 est la page Roadmap du site, l'ancienne est Roadmap 1.0, dans Travail, en local (D375)
        "roadmap/index.html": roadmap2(site_urls(1), "", "Roadmap · Dotbox"),
    }
    if not REMOVED:
        pages["roadmap-1/index.html"] = roadmap(site_urls(1), "", "Roadmap 1.0 · Dotbox")
    for d in DOCS:
        pages[doc_dir(d["slug"]) + "index.html"] = doc(d["slug"], site_urls(doc_dir(d["slug"]).count("/")), "", d["name"] + " · Dotbox")
    for path, html in pages.items():
        out = SITE / path
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text(with_search(document(html), path.count("/")), encoding="utf-8")
    demo = SITE / "ui-demo"
    demo.mkdir(parents=True, exist_ok=True)
    page = (WEB / "index.html").read_text(encoding="utf-8").replace("{version}", latest_version()).replace("{user}", "admin")
    page = page.replace('<script src="app.js', '<script src="demo-api.js"></script>\n<script src="app.js', 1)
    page = page.replace("</head>", '<link rel="stylesheet" href="demo.css">\n</head>', 1)
    (demo / "index.html").write_text(page, encoding="utf-8")
    for f in ("app.css", "app.js"):
        shutil.copyfile(WEB / f, demo / f)
    shutil.copyfile(UI_DEMO / "demo-api.js", demo / "demo-api.js")
    shutil.copyfile(UI_DEMO / "demo.css", demo / "demo.css")
    (SITE / "icons").mkdir(parents=True, exist_ok=True)
    for f in sorted(ICONS.glob("*.svg")):
        shutil.copyfile(f, SITE / "icons" / f.name)
    # les enregistrements bruts et les captures (Walkthrough): seulement dans le site local, jamais dans le repo
    # (ignorés par Git, ils contiennent le vrai domaine)
    if "walkthrough" in [d["slug"] for d in DOCS] and PRIVATE_CASTS.is_dir():
        for f in sorted(PRIVATE_CASTS.rglob("*")):
            if f.is_file():
                out = SITE / "getting-started" / "walkthrough" / f.relative_to(PRIVATE_CASTS)
                out.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(f, out)
    (SITE / "search.json").write_text(json.dumps(search_index(), ensure_ascii=False, separators=(",", ":")), encoding="utf-8")
    for f in ("search.js", "search.css"):
        shutil.copyfile(SITE_SRC / f, SITE / f)
    print(f"{len(pages)} pages -> {SITE}")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--fragment")
    ap.add_argument("--releases-fragment")
    ap.add_argument("--roadmap-fragment")
    ap.add_argument("--docs-fragments")
    ap.add_argument("--private", action="store_true", help="avec le Journal, CLI Output et En vrac (le site local)")
    args = ap.parse_args()
    if not args.private:
        REMOVED.update(PRIVATE)
        DOCS[:] = [d for d in DOCS if d["slug"] not in PRIVATE]
    if not (args.fragment or args.releases_fragment or args.roadmap_fragment or args.docs_fragments):
        site()
        return
    art = artifact_urls()
    if args.fragment:
        pathlib.Path(args.fragment).write_text(home(art, BLANK, "Dotbox"), encoding="utf-8")
    if args.releases_fragment:
        pathlib.Path(args.releases_fragment).write_text(releases(art, BLANK, "Dotbox Releases"), encoding="utf-8")
    if args.roadmap_fragment:
        pathlib.Path(args.roadmap_fragment).write_text(roadmap(art, BLANK, "Dotbox Roadmap"), encoding="utf-8")
    if args.docs_fragments:
        out = pathlib.Path(args.docs_fragments)
        out.mkdir(parents=True, exist_ok=True)
        for d in DOCS:
            (out / (d["slug"] + ".html")).write_text(doc(d["slug"], art, BLANK, "Dotbox " + d["name"]), encoding="utf-8")


if __name__ == "__main__":
    main()
