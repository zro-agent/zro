import { api } from "./lib/api.js";

export function mountSettings(root, { onSaved }) {
  const $ = (id) => root.querySelector(`#${id}`);
  let maskedKey = "";
  let agents = [];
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

  function renderAgents() {
    const cards = $("agent-cards");
    cards.replaceChildren();
    if (!agents.length) {
      const empty = document.createElement("p");
      empty.className = "rounded-box border border-dashed border-base-300 px-3 py-6 text-center text-sm opacity-40";
      empty.textContent = "No extra agents yet.";
      cards.append(empty);
      return;
    }
    agents = agents.map((agent, index) => ({ ...agent, key: agent.key ?? `agent-${index}-${agent.id}` }));
    for (const agent of agents) {
      const card = document.createElement("div");
      card.className = "rounded-box border border-base-300 p-3";
      card.innerHTML = `
        <div class="grid gap-2 sm:grid-cols-2">
          <label class="form-control"><span class="label-text mb-1 text-[0.65rem] uppercase tracking-wider opacity-50">Name</span>
            <input class="input input-sm w-full" data-field="name" maxlength="80"></label>
          <label class="form-control"><span class="label-text mb-1 text-[0.65rem] uppercase tracking-wider opacity-50">Model</span>
            <input class="input input-sm w-full font-mono" data-field="model"></label>
          <label class="form-control sm:col-span-2"><span class="label-text mb-1 text-[0.65rem] uppercase tracking-wider opacity-50">Expertise</span>
            <input class="input input-sm w-full" data-field="description" maxlength="500"></label>
          <label class="form-control sm:col-span-2"><span class="label-text mb-1 text-[0.65rem] uppercase tracking-wider opacity-50">Instructions</span>
            <textarea class="textarea textarea-sm w-full font-mono text-xs" rows="4" data-field="instructions"></textarea></label>
        </div>
        <div class="mt-2 flex justify-end">
          <button class="btn btn-ghost btn-xs text-error" data-remove>Remove</button>
        </div>`;
      for (const field of ["name", "model", "description", "instructions"]) {
        const input = card.querySelector(`[data-field=${field}]`);
        input.value = agent[field] ?? "";
        input.addEventListener("input", () => {
          agent[field] = input.value;
        });
      }
      card.querySelector("[data-remove]").addEventListener("click", () => {
        agents = agents.filter((a) => a !== agent);
        renderAgents();
      });
      cards.append(card);
    }
  }

  $("add-agent").addEventListener("click", () => {
    agents.push({
      id: `expert-${crypto.randomUUID().slice(0, 8)}`,
      key: `agent-new-${crypto.randomUUID()}`,
      name: "",
      description: "",
      model: "",
      instructions: "",
    });
    renderAgents();
  });

  $("save-agents").addEventListener("click", async () => {
    const payload = agents.map(({ key, ...agent }) => agent);
    try {
      await api.saveAgents(payload);
      agents = await api.agents();
      renderAgents();
      toast("Agents saved");
    } catch (error) {
      toast(error.message, "error");
    }
  });

  return {
    async show() {
      try {
        await loadConfig();
        agents = await api.agents();
        renderAgents();
        await loadMainAgent();
        showPane("provider");
      } catch (error) {
        toast(error.message, "error");
      }
    },
  };
}
