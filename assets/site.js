// The two files to edit for a new release or other servers.
const DOWNLOADS = "/data/downloads.json";
const SERVERS = "/data/servers.json";

// -- language ---------------------------------------------------------------------------

const german = document.documentElement.lang === "de";

/** The text in the language of the page. */
const text = (de, en) => german ? de : en;

// Changing the language stays at the same question or section.
for (const a of document.querySelectorAll(".lang a")) a.addEventListener("click", () => { a.hash = location.hash; });

// -- small helpers ----------------------------------------------------------------------

function el(tag, props = {}, ...children) {
  const e = Object.assign(document.createElement(tag), props);
  e.append(...children);
  return e;
}

async function load(url) {
  // A new address every minute: neither the browser nor the host's cache hands out an old list.
  const r = await fetch(`${url}?t=${Math.floor(Date.now() / 60000)}`, { cache: "no-cache" });
  if (!r.ok) throw new Error(`${url}: HTTP ${r.status}`);
  return r.json();
}

function failed(box, e) {
  console.error(e);
  box.replaceChildren(el("p", {},
    text("Die Daten konnten nicht geladen werden. Lade die Seite neu oder frag uns auf ", "This could not be loaded. Reload the page or ask on "),
    el("a", { href: "https://discord.gg/mBQ6WxHJAp" }, "Discord"), "."));
}

// -- downloads --------------------------------------------------------------------------

function showDownloads(box, d) {
  const file = (f, name) => el("li", {},
    el("div", {}, el("h3", {}, name), el("code", {}, f.file), " ",
      el("span", {}, f.size || "")),
    el("a", { className: "get", href: f.url }, text("Herunterladen", "Download")));
  box.replaceChildren(file(d.mod, "Mod"), file(d.launcher, "Launcher"));
}

function showVersion(d) {
  const day = new Date(`${d.date}T12:00`).toLocaleDateString(text("de-DE", "en-GB"), { day: "numeric", month: "long", year: "numeric" });
  for (const e of document.querySelectorAll("[data-version]")) {
    e.textContent = text(`Version ${d.version} vom ${day}`, `Version ${d.version}, ${day}`);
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
  const b = el("button", { type: "button", className: "copy" }, text("Kopieren", "Copy"));
  b.addEventListener("click", async () => {
    try {
      await navigator.clipboard.writeText(address);
      b.replaceChildren(text("Kopiert", "Copied"));
    } catch {
      b.replaceChildren(text("Bitte manuell kopieren", "Please copy by hand"));
    }
    setTimeout(() => b.replaceChildren(text("Kopieren", "Copy")), 2000);
  });
  return b;
}

function showServers(box, d) {
  box.replaceChildren(...d.maps.map((m) => {
    const info = el("p", {}, text(`${m.slots} Plätze pro Server`, `${m.slots} slots per server`));
    // A "vehicle" mod comes from the SubwaySim Discord: the card links there and names no file.
    if (m.mod?.vehicle) info.append(text(", benötigt die Fahrzeug-Mod aus dem ", ", requires the vehicle mod from the "),
      el("a", { href: m.mod.url }, text("Mods-Bereich des SubwaySim-2-Discords", "mods section of the SubwaySim 2 Discord")));
    else if (m.mod) info.append(text(", benötigt die Karten-Mod ", ", requires the map mod "), el("a", { href: m.mod.url }, m.mod.file));
    const rows = m.servers.map((s) => {
      const row = el("li", {}, el("strong", {}, s.name), el("code", {}, s.address), copyButton(s.address));
      if (s.liveMap) row.append(el("a", { href: s.liveMap }, text("Live-Karte", "Live map")));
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
