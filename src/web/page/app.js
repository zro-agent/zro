// Mounts the two views and switches between them with the URL hash.
const zroApp = (() => {
  const app = document.getElementById("app");
  const chat = zroChat.create();
  const settings = zroSettings.create({ onSaved: () => chat.refreshWorkspace() });

  app.append(chat.root, settings.root);
  chat.wire();

  function route() {
    const showSettings = location.hash.replace("#", "") === "settings";
    chat.root.hidden = showSettings;
    settings.root.hidden = !showSettings;
    if (showSettings) void settings.show();
    else void chat.show();
  }

  window.addEventListener("hashchange", route);
  window.addEventListener("keydown", (event) => {
    if (event.key === "," && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      location.hash = location.hash === "#settings" ? "" : "#settings";
    }
  });

  route();
})();
