/* La recherche du site (Q133, D232): un bouton dans la bannière du haut, qui ouvre la fenêtre. L'index (search.json) est écrit par build_site.py,
   avec le texte visible des pages publiques seulement, et lu une seule fois, à la première ouverture. */
(function () {
  "use strict";
  var me = document.currentScript;
  var root = me ? me.src.replace(/search\.js(\?.*)?$/, "") : "";
  var index = null, loading = null, results = [], active = 0;

  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }
  function norm(s) {
    return s.normalize("NFD").replace(/[̀-ͯ]/g, "").toLowerCase();
  }

  // ---------- la fenêtre
  var dlg = el("dialog", "srch");
  dlg.setAttribute("aria-label", "Search");
  var bar = el("div", "srch-bar");
  var input = el("input");
  input.type = "search";
  input.placeholder = "Search the site";
  input.setAttribute("aria-label", "Search the site");
  input.autocomplete = "off";
  input.spellcheck = false;
  var esc = el("kbd", "srch-esc", "Esc");
  bar.append(input, esc);
  var list = el("div", "srch-list");
  list.setAttribute("role", "listbox");
  var foot = el("p", "srch-foot");
  foot.innerHTML = "<span><kbd>↑</kbd><kbd>↓</kbd> to move</span><span><kbd>Enter</kbd> to open</span>";
  // les raccourcis du site (Q143), toujours actifs: / et ? sur toutes les pages, ceux de la doc en plus
  // (window.DotBoxKeys de layout.html). Sous un séparateur dans la recherche, et dans leur fenêtre (?)
  var shortcuts = [["/", "search"], ["?", "these shortcuts"]].concat(window.DotBoxKeys ? window.DotBoxKeys.list : []);
  var keysBox = el("div", "srch-keys");
  keysBox.append(el("p", "srch-keys-title", "Shortcuts"));
  var row = el("p", "srch-foot");
  shortcuts.forEach(function (k) {
    var item = el("span");
    item.append(el("kbd", null, k[0]), document.createTextNode(" " + k[1]));
    row.append(item);
  });
  keysBox.append(row);
  dlg.append(bar, list, foot, keysBox);

  // la fenêtre des raccourcis, ouverte par ?, au milieu de l'écran
  var keysDlg = el("dialog", "keys-dlg");
  keysDlg.setAttribute("aria-label", "Keyboard shortcuts");
  keysDlg.tabIndex = -1; // le focus sur la fenêtre, pas sur Close
  var dl = el("dl");
  shortcuts.forEach(function (k) {
    var dt = el("dt");
    dt.append(el("kbd", null, k[0]));
    dl.append(dt, el("dd", null, k[1].charAt(0).toUpperCase() + k[1].slice(1)));
  });
  var close = el("button", "keys-close");
  close.type = "button";
  close.append(el("kbd", null, "Esc"), document.createTextNode(" Close"));
  close.addEventListener("click", function () { keysDlg.close(); });
  keysDlg.append(el("h2", null, "Keyboard shortcuts"), dl, close);
  keysDlg.addEventListener("click", function (e) { if (e.target === keysDlg) keysDlg.close(); });
  esc.addEventListener("click", function () { dlg.close(); });
  dlg.addEventListener("click", function (e) { if (e.target === dlg) dlg.close(); });

  function load() {
    if (index) return Promise.resolve(index);
    if (!loading) {
      loading = fetch(root + "search.json").then(function (r) { return r.json(); }).then(function (data) {
        index = data.map(function (d) {
          return { page: d[0], head: d[1], url: d[2], text: d[3], p: norm(d[0]), h: norm(d[1]), t: norm(d[3]) };
        });
        return index;
      }).catch(function () { loading = null; return null; });
    }
    return loading;
  }

  function open() {
    if (dlg.open) return;
    dlg.showModal();
    input.select();
    load().then(function () { search(); });
  }

  // ---------- chercher: tous les mots doivent y être, le titre compte plus que le texte
  function search() {
    var q = norm(input.value.trim());
    list.textContent = "";
    results = [];
    active = 0;
    if (!index) {
      if (q) list.append(el("p", "srch-empty", "Loading…"));
      return;
    }
    if (!q) return;
    var words = q.split(/\s+/);
    index.forEach(function (d) {
      var score = 0;
      for (var i = 0; i < words.length; i++) {
        var w = words[i], s = 0;
        if (d.h.indexOf(w) >= 0) s += 10;
        if (d.p.indexOf(w) >= 0) s += 4;
        if (d.t.indexOf(w) >= 0) s += 1;
        if (!s) return;
        score += s;
      }
      if (d.h === q || d.h === "dotbox " + q) score += 20;
      results.push({ d: d, score: score });
    });
    results.sort(function (a, b) { return b.score - a.score; });
    results = results.slice(0, 40);
    if (!results.length) {
      list.append(el("p", "srch-empty", "Nothing found for “" + input.value.trim() + "”."));
      return;
    }
    // regroupées par page, dans l'ordre de la meilleure réponse de chaque page
    var groups = [], byPage = {};
    results.forEach(function (r) {
      if (!byPage[r.d.page]) { byPage[r.d.page] = []; groups.push(r.d.page); }
      byPage[r.d.page].push(r);
    });
    results = [];
    groups.forEach(function (page) {
      list.append(el("p", "srch-page", page));
      byPage[page].forEach(function (r) {
        var a = el("a", "srch-hit");
        a.href = root + r.d.url;
        a.setAttribute("role", "option");
        var head = el("span", "srch-head");
        mark(head, r.d.head || r.d.page, words);
        var snip = el("span", "srch-snip");
        mark(snip, snippet(r.d.text, words), words);
        a.append(head, snip);
        a.addEventListener("mousemove", function () { select(results.indexOf(a)); });
        a.addEventListener("click", function () { dlg.close(); });
        list.append(a);
        results.push(a);
      });
    });
    select(0);
  }

  // ---------- le passage du texte autour du premier mot trouvé
  function snippet(text, words) {
    var t = norm(text), at = -1;
    for (var i = 0; i < words.length && at < 0; i++) at = t.indexOf(words[i]);
    if (at < 0) return text.slice(0, 140) + (text.length > 140 ? "…" : "");
    var from = Math.max(0, at - 50), to = Math.min(text.length, at + 110);
    if (from > 0) from = text.indexOf(" ", from) + 1 || from;
    return (from > 0 ? "…" : "") + text.slice(from, to) + (to < text.length ? "…" : "");
  }
  function mark(node, text, words) {
    var t = norm(text), spans = [];
    words.forEach(function (w) {
      var i = 0;
      while (w && (i = t.indexOf(w, i)) >= 0) { spans.push([i, i + w.length]); i += w.length; }
    });
    spans.sort(function (a, b) { return a[0] - b[0]; });
    var pos = 0;
    spans.forEach(function (s) {
      if (s[0] < pos) return;
      node.append(text.slice(pos, s[0]), el("mark", null, text.slice(s[0], s[1])));
      pos = s[1];
    });
    node.append(text.slice(pos));
  }

  function select(i) {
    if (!results.length || i < 0) return;
    if (results[active]) results[active].removeAttribute("aria-selected");
    active = (i + results.length) % results.length;
    results[active].setAttribute("aria-selected", "true");
    results[active].scrollIntoView({ block: "nearest" });
  }

  input.addEventListener("input", search);
  input.addEventListener("keydown", function (e) {
    if (e.key === "ArrowDown") { select(active + 1); e.preventDefault(); }
    else if (e.key === "ArrowUp") { select(active - 1); e.preventDefault(); }
    else if (e.key === "Enter" && results[active]) { e.preventDefault(); dlg.close(); location.href = results[active].href; }
  });

  // ---------- l'entrée: le bouton de la bannière
  function kbd(t) { return el("kbd", null, t); }
  var topr = document.querySelector(".top .topr");
  if (topr) {
    var btn = el("button", "ext srch-btn");
    btn.type = "button";
    btn.setAttribute("aria-label", "Search the site");
    btn.append(el("span", null, "Search"), kbd("/"));
    btn.addEventListener("click", open);
    topr.insertBefore(btn, topr.querySelector(".gh"));
  }
  document.body.append(dlg);
  window.DotBoxSearch = { open: open };
  document.body.append(keysDlg);
  function openKeys() { if (!keysDlg.open) { keysDlg.showModal(); keysDlg.focus(); } }

  document.addEventListener("keydown", function (e) {
    if ((e.key !== "/" && e.key !== "?") || e.ctrlKey || e.metaKey || e.altKey) return;
    var t = e.target, tag = t && t.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable)) return;
    if (document.querySelector("dialog[open]")) return;
    e.preventDefault();
    if (e.key === "?") openKeys(); else open();
  });

  // ---------- en arrivant d'un résultat: le contenu fait par le script de la page (CLI, Releases,
  // Roadmap) n'existe pas encore quand le navigateur cherche l'ancre, on y retourne une fois la page prête
  function toHash() {
    var id = decodeURIComponent(location.hash.slice(1)), target = id && document.getElementById(id);
    if (!target) return;
    target.scrollIntoView();
    target.classList.add("srch-target");
    setTimeout(function () { target.classList.remove("srch-target"); }, 1600);
  }
  if (location.hash) {
    if (document.readyState === "complete") setTimeout(toHash, 50);
    else window.addEventListener("load", function () { setTimeout(toHash, 50); });
  }
  window.addEventListener("hashchange", toHash);
})();
