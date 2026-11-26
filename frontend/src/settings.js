import { api } from "./lib/api.js";

export function mountSettings(root, { onSaved }) {
  const $ = (id) => root.querySelector(`#${id}`);
  let maskedKey = "";
  let browsing = "";
  let toastTimer = null;

  function toast(message, kind = "success") {
    const box = $("settings-toast");
    box.classList.remove("hidden");
    const alert = box.querySelector("[data-role=message]");
    alert.className = `alert alert-sm alert-${kind}`;
    alert.textContent = message;
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => box.classList.add("hidden"), 2600);
  }

  function showPane(name) {
    for (const tab of root.querySelectorAll(".tab")) {
      tab.classList.toggle("tab-active", tab.dataset.pane === name);
    }
    for (const panel of root.querySelectorAll("[data-panel]")) {
      panel.classList.toggle("hidden", panel.dataset.panel !== name);
    }
    if (name === "workspace") {
      void browse(browsing);
      void loadTools();
    }
  }

  root.querySelector(".tabs").addEventListener("click", (event) => {
    const tab = event.target.closest(".tab");
    if (tab) showPane(tab.dataset.pane);
  });
  $("close-settings").addEventListener("click", () => {
    location.hash = "";
  });

  async function loadConfig() {
    const config = await api.config();
    $("provider-url").value = config.provider_url ?? "";
    $("provider-model").value = config.openai_model ?? "";
    $("provider-key").value = config.openai_api_key ?? "";
    $("provider-key").dataset.masked = "yes";
    maskedKey = config.openai_api_key ?? "";
    $("workspace-path").value = config.workspace ?? "";
    browsing = config.workspace ?? "~";
  }

  $("save-provider").addEventListener("click", async () => {
    const key = $("provider-key").value;
    const body = {
      provider_url: $("provider-url").value.trim(),
      openai_model: $("provider-model").value.trim(),
    };
    if (key && key !== maskedKey) body.openai_api_key = key;
    try {
      await api.saveConfig(body);
      toast("Provider saved");
    } catch (error) {
      toast(error.message, "error");
    }
  });

  $("refresh-models").addEventListener("click", async () => {
    try {
      const models = await api.models();
      $("model-count").textContent = models.length
        ? `${models.length} models: ${models.slice(0, 4).join(", ")}…`
        : "the endpoint returned no models";
    } catch (error) {
      $("model-count").textContent = error.message;
    }
  });

  async function browse(path) {
    try {
      const listing = await api.browse(path);
      browsing = listing.path;
      $("workspace-path").value = listing.path;
      const list = $("workspace-entries");
      list.replaceChildren();
      for (const entry of listing.entries) {
        const item = document.createElement("li");
        const button = document.createElement("button");
        button.className = "flex w-full items-center gap-2 text-left";
        button.innerHTML = `<span class="opacity-50">${entry.directory ? "▸" : "·"}</span><span class="truncate"></span>`;
        button.querySelector("span:last-child").textContent = entry.name;
        if (entry.directory) {
          button.addEventListener("click", () => browse(`${listing.path}/${entry.name}`));
        } else {
          button.disabled = true;
          button.classList.add("opacity-50");
        }
        item.append(button);
        list.append(item);
      }
    } catch (error) {
      toast(error.message, "error");
    }
  }

  $("workspace-up").addEventListener("click", () => {
    const parent = browsing.replace(/\/[^/]+\/?$/, "") || "/";
    void browse(parent);
  });
  $("workspace-use").addEventListener("click", async () => {
    try {
      await api.saveConfig({ workspace: $("workspace-path").value.trim() });
      await onSaved?.();
      toast("Workspace set; the next turn uses it");
    } catch (error) {
      toast(error.message, "error");
    }
  });

  async function loadTools() {
    try {
      const tools = await api.tools();
      const list = $("tool-list");
      list.replaceChildren();
      for (const tool of tools) {
        const item = document.createElement("li");
        item.className = "flex gap-2";
        const name = document.createElement("code");
        name.className = "rounded bg-base-300 px-1.5 py-0.5 text-xs";
        name.textContent = tool.name;
        const description = document.createElement("span");
        description.className = "opacity-60";
        description.textContent = tool.description;
        item.append(name, description);
        list.append(item);
      }
    } catch (error) {
      $("tool-list").textContent = error.message;
    }
  }

  async function loadMainAgent() {
    const agent = await api.mainAgent();
    $("agent-name").value = agent.name ?? "";
    $("agent-description").value = agent.description ?? "";
    $("agent-instructions").value = agent.instructions ?? "";
  }

  $("save-agent").addEventListener("click", async () => {
    try {
      await api.saveMainAgent({
        name: $("agent-name").value,
        description: $("agent-description").value,
        instructions: $("agent-instructions").value,
      });
      toast("Main agent saved");
    } catch (error) {
      toast(error.message, "error");
    }
  });

  return {
    async show() {
      try {
        await loadConfig();
        await loadMainAgent();
        showPane("provider");
      } catch (error) {
        toast(error.message, "error");
      }
    },
  };
}
