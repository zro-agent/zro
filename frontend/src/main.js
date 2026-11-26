import "./app.css";
import { mountChat } from "./chat.js";
import { mountSettings } from "./settings.js";

const app = document.createElement("div");
app.id = "app";
app.className = "h-dvh overflow-hidden";

// Views come from sibling documents so the markup stays real HTML (see vite.config.js).
async function loadView(name) {
  const response = await fetch(`/views/${name}.html`);
  if (!response.ok) throw new Error(`could not load the ${name} view (${response.status})`);
  return new DOMParser().parseFromString(await response.text(), "text/html").body.firstElementChild;
}

async function start() {
  // Mount into a detached element: the live document never holds a half-built tree,
  // and a runtime error shows a message instead of a blank page.
  const staging = document.createElement("div");
  const chatMarkup = await loadView("chat");
  const settingsMarkup = await loadView("settings");
  staging.append(chatMarkup, settingsMarkup);
  staging.lastElementChild.classList.add("hidden");

  const [chatView, settingsView] = staging.children;
  const chat = mountChat(chatView);
  const settings = mountSettings(settingsView, { onSaved: () => chat.refreshWorkspace() });
  chat.start();

  app.append(chatView, settingsView);
  document.body.append(app);

  let settingsLoaded = false;

  // Two views, one URL hash: #settings, everything else is the chat.
  async function route() {
    const onSettings = location.hash === "#settings";
    settingsView.classList.toggle("hidden", !onSettings);
    chatView.classList.toggle("hidden", onSettings);

    if (onSettings) {
      if (settingsLoaded) return;
      settingsLoaded = true;
      await settings.show();
      return;
    }
    await chat.refreshWorkspace();
    await chat.show();
  }

  chatView.querySelector("#open-settings").addEventListener("click", () => {
    location.hash = "#settings";
  });

  window.addEventListener("hashchange", route);
  await route();
}

start().catch((error) => {
  app.textContent = `Could not start: ${error.message}`;
  throw error;
});
