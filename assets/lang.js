// Runs in <head>, before the page is drawn. Every page has a line that leads to the other language. It is shown when the
// visitor prefers that one: the language picked last, else the browser's. Nobody is redirected.
(() => {
  let wanted = null;
  try { wanted = localStorage.getItem("lang"); } catch {}
  const german = /^de/i.test(wanted || navigator.language || "en");
  if (german !== (document.documentElement.lang === "de")) document.documentElement.classList.add("other");
})();
