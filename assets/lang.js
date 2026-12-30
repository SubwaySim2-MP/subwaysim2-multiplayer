// Runs in <head>, before the page is drawn: ?lang=de / ?lang=en, else the last choice, else the browser's language.
(() => {
  let saved = null;
  try { saved = localStorage.getItem("lang"); } catch {}
  const wanted = new URLSearchParams(location.search).get("lang") || saved || navigator.language || "en";
  document.documentElement.lang = /^de/i.test(wanted) ? "de" : "en";
  document.documentElement.classList.add("js");
})();
