// The two files to edit for a new release or other servers.
const DOWNLOADS = "/data/downloads.json";
const SERVERS = "/data/servers.json";

// -- language ---------------------------------------------------------------------------

const langButtons = document.querySelectorAll("[data-set]");
const title = document.querySelector("title");

function setLang(lang) {
  document.documentElement.lang = lang;
  document.title = title.dataset[lang];
  for (const b of langButtons) b.setAttribute("aria-pressed", b.dataset.set === lang);
}
for (const b of langButtons) {
  b.addEventListener("click", () => {
    setLang(b.dataset.set);
    try { localStorage.setItem("lang", b.dataset.set); } catch {}
  });
}
setLang(document.documentElement.lang);

// -- small helpers ----------------------------------------------------------------------

function el(tag, props = {}, ...children) {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...children);
  return e;
}

/** A text in both languages; the style sheet shows the one of the page. */
function both(de, en) {
  const f = document.createDocumentFragment();
  for (const [lang, text] of [["de", de], ["en", en]]) {
    const s = el("span", { lang }, text);
    s.dataset.l = lang;
    f.append(s);
  }
  return f;
}

async function load(url) {
  const r = await fetch(url, { cache: "no-cache" });
  if (!r.ok) throw new Error(`${url}: HTTP ${r.status}`);
  return r.json();
}

function failed(box, e) {
  console.error(e);
  box.replaceChildren(el("p", {},
    both("Die Daten konnten nicht geladen werden. Lade die Seite neu oder frag uns auf ", "This could not be loaded. Reload the page or ask on "),
    el("a", { href: "https://discord.gg/mBQ6WxHJAp" }, "Discord"), "."));
}

// -- downloads --------------------------------------------------------------------------

function showDownloads(box, d) {
  const file = (f, de, en) => el("li", {},
    el("div", {}, el("h3", {}, both(de, en)), el("code", {}, f.file), " ",
      el("span", {}, f.size || "")),
    el("a", { className: "get", href: f.url }, both("Herunterladen", "Download")));
  box.replaceChildren(file(d.mod, "Mod", "Mod"), file(d.launcher, "Launcher", "Launcher"));
}

function showVersion(d) {
  const day = (lang) => new Date(`${d.date}T12:00`).toLocaleDateString(lang, { day: "numeric", month: "long", year: "numeric" });
  for (const e of document.querySelectorAll("[data-version]")) {
    e.replaceChildren(both(`Version ${d.version} vom ${day("de-DE")}`, `Version ${d.version}, ${day("en-GB")}`));
  }
}

const downloads = document.getElementById("downloads");
if (downloads || document.querySelector("[data-version]")) {
  load(DOWNLOADS)
    .then((d) => { showVersion(d); if (downloads) showDownloads(downloads, d); })
    .catch((e) => { if (downloads) failed(downloads, e); else console.error(e); });
}

// -- servers ----------------------------------------------------------------------------

function copyButton(address) {
  const b = el("button", { type: "button", className: "copy" }, both("Kopieren", "Copy"));
  b.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(address);
      b.replaceChildren(both("Kopiert", "Copied"));
    } catch {
      b.replaceChildren(both("Bitte manuell kopieren", "Please copy by hand"));
    }
    setTimeout(() => b.replaceChildren(both("Kopieren", "Copy")), 2000);
  });
  return b;
}

function showServers(box, d) {
  box.replaceChildren(...d.maps.map((m) => {
    const info = el("p", {}, both(`${m.slots} Plätze pro Server`, `${m.slots} slots per server`));
    if (m.mod) info.append(both(", benötigt die Karten-Mod ", ", requires the map mod "), el("a", { href: m.mod.url }, m.mod.file));
    const rows = m.servers.map((s) => {
      const row = el("li", {}, el("strong", {}, s.name), el("code", {}, s.address), copyButton(s.address));
      if (s.liveMap) row.append(el("a", { href: s.liveMap }, both("Live-Karte", "Live map")));
      return row;
    });
    return el("div", { className: "map" },
      m.image ? el("img", { src: m.image, alt: "", loading: "lazy", width: 800, height: 450 }) : "",
      el("div", {}, el("h3", {}, m.map), info, el("ul", { className: "servers" }, ...rows)));
  }));
}

const servers = document.getElementById("server-list");
if (servers) load(SERVERS).then((d) => showServers(servers, d)).catch((e) => failed(servers, e));

// -- FAQ: a link to a question opens it -------------------------------------------------

function openQuestion() {
  const q = location.hash && document.getElementById(location.hash.slice(1));
  if (q && q.tagName === "DETAILS") {
    q.open = true;
    q.scrollIntoView();
  }
}
addEventListener("hashchange", openQuestion);
openQuestion();
