// The colour scheme: "auto" follows the system, "light" and "dark" are chosen. The choice is
// kept in localStorage, which plugin pages on this origin read too. Loaded before the first
// paint so the page never flashes the wrong theme.
(() => {
  const KEY = "zro-theme";
  const modes = ["auto", "light", "dark"];
  const saved = () => (modes.includes(localStorage.getItem(KEY)) ? localStorage.getItem(KEY) : "auto");

  function apply() {
    const mode = saved();
    if (mode === "auto") document.documentElement.removeAttribute("data-theme");
    else document.documentElement.dataset.theme = mode;
    for (const button of document.querySelectorAll("[data-theme-toggle]")) {
      const label = `Theme: ${mode}`;
      if (button.textContent !== label) button.textContent = label;
    }
  }

  document.addEventListener("click", (event) => {
    if (!event.target.closest?.("[data-theme-toggle]")) return;
    localStorage.setItem(KEY, modes[(modes.indexOf(saved()) + 1) % modes.length]);
    apply();
  });
  window.addEventListener("storage", apply);
  new MutationObserver(apply).observe(document.documentElement, { childList: true, subtree: true });
  apply();
})();
