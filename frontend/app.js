const $ = (id) => document.getElementById(id);
const messages = $("messages");
const form = $("chat-form");
const input = $("input");
const dialog = $("settings");

// Provider types: add an entry here to support another API.
const TYPES = [
  { id: "openai", label: "OpenAI", baseUrl: "https://api.openai.com/v1" },
  { id: "anthropic", label: "Anthropic", baseUrl: "https://api.anthropic.com/v1" },
  { id: "ollama", label: "Ollama", baseUrl: "http://localhost:11434/v1" },
];

const DEFAULTS = {
  active: null,
  model: "",
  system: "",
  providers: [],
};

// Settings live in ~/.zrocore/settings.json, reached through the backend.
let saved = structuredClone(DEFAULTS);
let draft = null; // edited copy while the modal is open

async function loadSettings() {
  try {
    const res = await fetch("/api/settings");
    saved = { ...structuredClone(DEFAULTS), ...(await res.json()) };
  } catch {
    console.warn("could not load settings, using defaults");
  }
}

async function saveSettings(value) {
  const res = await fetch("/api/settings", {
    method: "PUT",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(value),
  });
  if (!res.ok) throw new Error(`save failed (${res.status})`);
  saved = structuredClone(value);
}

function providerCard(p) {
  const card = document.createElement("div");
  card.className = "provider";

  const head = document.createElement("div");
  head.className = "provider-head";

  const use = document.createElement("label");
  use.title = "Use this provider for new messages";
  const radio = document.createElement("input");
  radio.type = "radio";
  radio.name = "active";
  radio.checked = p.id === draft.active;
  radio.onchange = () => (draft.active = p.id);
  use.append(radio, "Use");
  head.append(use);

  const name = document.createElement("input");
  name.placeholder = "Name (e.g. Work OpenAI)";
  name.value = p.name ?? "";
  name.oninput = () => (p.name = name.value);
  head.append(name);

  const remove = document.createElement("button");
  remove.type = "button";
  remove.textContent = "✕";
  remove.title = "Remove";
  remove.onclick = () => {
    draft.providers = draft.providers.filter((x) => x !== p);
    if (draft.active === p.id) draft.active = draft.providers[0]?.id ?? null;
    renderProviders();
  };
  head.append(remove);
  card.append(head);

  const type = document.createElement("select");
  for (const t of TYPES) {
    const o = document.createElement("option");
    o.value = t.id;
    o.textContent = t.label;
    o.selected = t.id === p.type;
    type.append(o);
  }
  card.append(labelled("Type", type));
  type.onchange = () => {
    p.type = type.value;
    const t = TYPES.find((x) => x.id === p.type);
    p.baseUrl = t.baseUrl;
    renderProviders();
  };

  for (const [field, label, extra] of [
    ["baseUrl", "Base URL", {}],
    ["apiKey", "API key", { type: "password", autocomplete: "off" }],
  ]) {
    const el = document.createElement("input");
    Object.assign(el, extra);
    el.value = p[field] ?? "";
    el.oninput = () => (p[field] = el.value);
    card.append(labelled(label, el));
  }

  const footer = document.createElement("div");
  footer.className = "provider-foot";
  const test = document.createElement("button");
  test.type = "button";
  test.textContent = "Test connection";
  const status = document.createElement("span");
  status.className = "status";
  test.onclick = async () => {
    test.disabled = true;
    status.textContent = "testing…";
    status.className = "status";
    try {
      const res = await fetch("/api/providers/test", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(p),
      });
      const r = await res.json();
      status.textContent = r.ok ? "connected" : `failed: ${r.error ?? r.status}`;
      status.className = `status ${r.ok ? "ok" : "bad"}`;
    } catch {
      status.textContent = "failed: request error";
      status.className = "status bad";
    } finally {
      test.disabled = false;
    }
  };
  footer.append(test, status);
  card.append(footer);

  return card;
}

function labelled(text, el) {
  const l = document.createElement("label");
  l.textContent = text;
  l.append(el);
  return l;
}

function renderProviders() {
  const list = $("providers");
  list.replaceChildren(...draft.providers.map(providerCard));
  if (!draft.providers.length) {
    const p = document.createElement("p");
    p.className = "empty";
    p.textContent = "No providers yet. Add one below.";
    list.append(p);
  }
}

function selectSection(id) {
  for (const tab of $("sections").children)
    tab.classList.toggle("active", tab.dataset.section === id);
  $("ai-pane").hidden = id !== "ai";
  $("general-pane").hidden = id !== "general";
}

for (const tab of $("sections").children)
  tab.onclick = () => selectSection(tab.dataset.section);

$("settings-btn").onclick = () => {
  draft = structuredClone(saved);
  $("model").value = draft.model;
  $("system").value = draft.system;
  renderProviders();
  selectSection("ai");
  dialog.showModal();
};

// Form has method="dialog", so a click closes it; only save on the Save button.
dialog.addEventListener("close", async () => {
  if (dialog.returnValue !== "save" || !draft) return;
  draft.model = $("model").value;
  draft.system = $("system").value;
  try {
    await saveSettings(draft);
  } catch (e) {
    alert(`Could not save settings: ${e.message}`);
  }
  draft = null;
});

$("add-provider").onclick = () => {
  const type = TYPES[0];
  const p = {
    id: crypto.randomUUID(),
    name: `OpenAI ${draft.providers.filter((x) => x.type === type.id).length + 1}`,
    type: type.id,
    baseUrl: type.baseUrl,
    apiKey: "",
  };
  draft.providers.push(p);
  draft.active ??= p.id;
  renderProviders();
};

// Chats live in memory only; reload starts fresh.
let chats = [{ title: "New chat", messages: [] }];
let current = chats[0];

function renderChats() {
  const nav = $("chats");
  nav.replaceChildren(
    ...chats.map((chat, i) => {
      const b = document.createElement("button");
      b.textContent = chat.title;
      b.className = i === chats.indexOf(current) ? "active" : "";
      b.onclick = () => {
        current = chat;
        renderChats();
        renderMessages();
      };
      return b;
    }),
  );
  $("chat-title").textContent = current.title;
}

function renderMessages() {
  messages.replaceChildren();
  if (!current.messages.length) {
    const p = document.createElement("p");
    p.className = "empty";
    p.textContent = "No messages yet. Say hi.";
    messages.append(p);
    return;
  }
  for (const { role, text } of current.messages) add(role, text);
}

function add(role, text) {
  messages.querySelector(".empty")?.remove();
  const el = document.createElement("div");
  el.className = `msg ${role}`;
  el.textContent = text;
  messages.append(el);
  messages.scrollTop = messages.scrollHeight;
}

$("new-chat").onclick = () => {
  current = { title: "New chat", messages: [] };
  chats.push(current);
  renderChats();
  renderMessages();
  input.focus();
};

form.onsubmit = async (e) => {
  e.preventDefault();
  const text = input.value.trim();
  if (!text) return;
  input.value = "";

  current.messages.push({ role: "user", text });
  if (current.title === "New chat") {
    current.title = text.slice(0, 30);
    renderChats();
  }
  add("user", text);

  try {
    const res = await fetch("/api/chat", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        message: text,
        model: saved.model,
        system: saved.system,
        provider: saved.providers.find((p) => p.id === saved.active) ?? null,
      }),
    });
    const data = await res.json();
    current.messages.push({ role: "bot", text: data.reply });
    add("bot", data.reply);
  } catch {
    add("bot", "Request failed.");
  }
};

renderChats();
await loadSettings();
