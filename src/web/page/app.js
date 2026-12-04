// Mounts the chat, with settings as a modal over it. `#settings` in the address opens the
// modal, so the back button and /settings work.
const zroApp = (async () => {
  const app = document.getElementById("app");
  const chat = await zroChat.create();
  const closeSettings = () => {
    if (location.hash === "#settings") location.hash = "";
  };
  const settings = await zroSettings.create({
    // Not awaited: the refresh asks every provider for its models, and one that cannot be
    // reached must not keep a finished save looking unfinished.
    onSaved: () => void chat.refreshWorkspace().catch((error) => console.warn("refresh failed", error)),
    onPage: (url) => chat.openPage(url),
    onClose: closeSettings,
  });

  app.append(chat.root, settings.root);
  chat.wire();

  function route() {
    const wanted = location.hash === "#settings";
    if (wanted && !settings.root.open) {
      settings.root.showModal();
      void settings.show();
    } else if (!wanted && settings.root.open) {
      settings.root.close();
    }
  }

  window.addEventListener("hashchange", route);
  window.addEventListener("keydown", (event) => {
    if (event.key === "," && (event.metaKey || event.ctrlKey)) {
      event.preventDefault();
      if (settings.root.open) settings.leave();
      else location.hash = "#settings";
    }
  });

  await chat.show();
  route();
})();
