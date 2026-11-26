import { api, streamReply } from "./lib/api.js";
import { markdown } from "./lib/markdown.js";

const STORAGE_KEY = "zro.session";
const SUGGESTIONS = [
  "What is in this folder?",
  "Run the tests",
  "Summarise the README",
  "Create notes.md with a short plan",
];

export function mountChat(root) {
  const $ = (id) => root.querySelector(`#${id}`);
  const chatList = $("chat-list");
  const turns = $("turns");
  const transcript = $("transcript");
  const composer = $("composer");
  const send = $("send");
  const stop = $("stop-reply");
  const modelSelect = $("model-select");
  const agentSelect = $("agent-select");

  let sessionId = localStorage.getItem(STORAGE_KEY);
  let sessions = [];
  let streaming = null;
  let draft = null;

  function remember(id) {
    sessionId = id;
    if (id) localStorage.setItem(STORAGE_KEY, id);
    else localStorage.removeItem(STORAGE_KEY);
  }

  function renderList() {
    chatList.replaceChildren();
    if (!sessions.length) {
      const empty = document.createElement("p");
      empty.className = "px-2 py-3 text-xs opacity-40";
      empty.textContent = "No chats yet.";
      chatList.append(empty);
      return;
    }
    for (const session of sessions) {
      const row = document.createElement("div");
      row.className =
        "group relative flex items-center rounded-field " +
        (session.id === sessionId ? "rail-active bg-base-300/60" : "hover:bg-base-300/40");

      const open = document.createElement("button");
      open.className = "flex min-w-0 flex-1 flex-col items-start gap-0.5 px-2.5 py-1.5 text-left";
      open.dataset.id = session.id;
      const title = document.createElement("span");
      title.className = "w-full truncate text-sm";
      title.textContent = session.title;
      const meta = document.createElement("span");
      meta.className = "text-[0.65rem] opacity-40";
      meta.textContent = `${session.message_count} message${session.message_count === 1 ? "" : "s"}`;
      open.append(title, meta);

      const actions = document.createElement("div");
      actions.className = "flex pr-1 opacity-0 group-hover:opacity-100 focus-within:opacity-100";
      const rename = document.createElement("button");
      rename.className = "btn btn-ghost btn-xs";
      rename.dataset.action = "rename";
      rename.dataset.id = session.id;
      rename.title = "Rename";
      rename.textContent = "✎";
      const remove = document.createElement("button");
      remove.className = "btn btn-ghost btn-xs text-error";
      remove.dataset.action = "delete";
      remove.dataset.id = session.id;
      remove.title = "Delete";
      remove.textContent = "×";
      actions.append(rename, remove);

      row.append(open, actions);
      chatList.append(row);
    }
  }

  function renderTitle() {
    const current = sessions.find((s) => s.id === sessionId);
    $("chat-title").textContent = current ? current.title : "New chat";
    document.title = current ? `${current.title} · zro` : "zro";
  }

  function turnElement(role, content) {
    const wrapper = document.createElement("article");
    wrapper.className = "px-6 py-4 " + (role === "user" ? "turn-user" : "");
    const inner = document.createElement("div");
    inner.className = "mx-auto max-w-3xl";
    const label = document.createElement("div");
    label.className = "mb-1 text-[0.65rem] uppercase tracking-[0.16em] opacity-40";
    label.textContent = role === "user" ? "You" : "zro";
    const body = document.createElement("div");
    body.className = "prose-chat text-sm leading-relaxed";
    if (role === "user" || content.startsWith("Error: ")) body.textContent = content;
    else body.innerHTML = markdown(content);
    inner.append(label, body);
    wrapper.append(inner);
    return wrapper;
  }

  function turnCount() {
    return turns.querySelectorAll("article").length;
  }

  function nearBottom() {
    return transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < 120;
  }

  function scrollDown(force = false) {
    if (force || nearBottom()) transcript.scrollTop = transcript.scrollHeight;
  }

  function renderMessages(messages) {
    turns.replaceChildren();
    for (const message of messages) turns.append(turnElement(message.role, message.content));
    $("empty-state").classList.toggle("hidden", messages.length > 0);
    scrollDown(true);
  }

  async function loadSessions() {
    sessions = await api.sessions();
    if (sessionId && !sessions.some((s) => s.id === sessionId)) remember(null);
    renderList();
    renderTitle();
  }

  async function openSession(id) {
    // A reply belongs to the chat it was started in, so it keeps writing there.
    remember(id);
    if (draft?.sessionId === id) {
      turns.replaceChildren();
      for (const message of draft.prior) turns.append(turnElement(message.role, message.content));
      turns.append(draft.reply);
      $("empty-state").classList.add("hidden");
    } else {
      renderMessages(await api.messages(id));
    }
    renderList();
    renderTitle();
    composer.focus();
  }

  async function startEmptySession() {
    const { session_id: id } = await api.newSession(agentSelect.value);
    remember(id);
    await loadSessions();
    renderMessages([]);
    composer.focus();
    return id;
  }

  async function ensureSession() {
    if (sessionId) return sessionId;
    const first = sessions[0];
    if (first) {
      await openSession(first.id);
      return first.id;
    }
    return startEmptySession();
  }

  function setBusy(busy) {
    send.disabled = busy;
    stop.classList.toggle("hidden", !busy);
    composer.dataset.busy = busy ? "yes" : "";
  }

  async function submit() {
    const text = composer.value.trim();
    if (!text || streaming) return;
    const target = await ensureSession();
    composer.value = "";
    autosize();

    const prior = turnCount() ? await api.messages(target) : [];
    const userTurn = turnElement("user", text);
    turns.append(userTurn);
    $("empty-state").classList.add("hidden");

    const bubble = document.createElement("article");
    bubble.className = "px-6 py-4";
    const inner = document.createElement("div");
    inner.className = "mx-auto max-w-3xl";
    const label = document.createElement("div");
    label.className = "mb-1 text-[0.65rem] uppercase tracking-[0.16em] opacity-40";
    label.textContent = "zro";
    const body = document.createElement("div");
    body.className = "prose-chat text-sm leading-relaxed caret";
    body.textContent = "…";
    inner.append(label, body);
    bubble.append(inner);
    turns.append(bubble);
    scrollDown(true);

    streaming = { sessionId: target, controller: new AbortController() };
    draft = { sessionId: target, prior, reply: bubble, text: "" };
    setBusy(true);

    try {
      for await (const event of streamReply({ sessionId: target, message: text, model: modelSelect.value, agentId: agentSelect.value })) {
        if (event.type === "session" && !target) remember(event.data);
        if (event.type === "error") {
          draft.text = draft.text ? `${draft.text}\n\nError: ${event.data}` : `Error: ${event.data}`;
          body.classList.remove("caret");
          body.textContent = draft.text;
          break;
        }
        if (event.type !== "delta") continue;
        draft.text += event.data;
        body.innerHTML = markdown(draft.text);
        scrollDown();
      }
    } catch (error) {
      draft.text = draft.text || `Error: ${error.message}`;
      body.textContent = draft.text;
    } finally {
      body.classList.remove("caret");
      if (draft.text) body.innerHTML = markdown(draft.text);
      else body.textContent = "Error: the reply was empty.";
      streaming = null;
      draft = null;
      setBusy(false);
      await loadSessions();
    }
  }

  async function cancel() {
    if (!streaming) return;
    await api.cancel(streaming.sessionId).catch(() => {});
  }

    function autosize() {
    composer.style.height = "auto";
    composer.style.height = `${Math.min(composer.scrollHeight, 200)}px`;
  }

  async function loadModels() {
    const current = modelSelect.value;
    try {
      const models = await api.models();
      modelSelect.replaceChildren(new Option("default", ""));
      for (const model of models) modelSelect.append(new Option(model, model));
      if (current) modelSelect.value = current;
    } catch (error) {
      modelSelect.replaceChildren(new Option("default", ""));
      console.warn("model list unavailable", error);
    }
  }

  // Agents come from the app settings plus extension folders, so the list fills late too.
  async function loadAgents() {
    try {
      const agents = await api.agents();
      agentSelect.replaceChildren(new Option("main agent", ""));
      for (const agent of agents) agentSelect.append(new Option(agent.name, agent.id));
    } catch (error) {
      agentSelect.replaceChildren(new Option("main agent", ""));
      console.warn("agent list unavailable", error);
    }
  }

  // Models come from the configured endpoint, so the select fills late and never blocks first paint.
  async function loadModels() {
    const current = modelSelect.value;
    try {
      const models = await api.models();
      modelSelect.replaceChildren(new Option("default", ""));
      for (const model of models) modelSelect.append(new Option(model, model));
      if (current) modelSelect.value = current;
    } catch (error) {
      modelSelect.replaceChildren(new Option("default", ""));
      console.warn("model list unavailable", error);
    }
  }

  function start() {
    void loadModels();
    void loadAgents();

    chatList.addEventListener("click", async (event) => {
      const button = event.target.closest("button");
      if (!button) return;
      const { id, action } = button.dataset;
      if (action === "rename") {
        const current = sessions.find((s) => s.id === id)?.title ?? "";
        const title = window.prompt("Rename chat", current);
        if (title?.trim()) {
          await api.rename(id, title.trim());
          await loadSessions();
        }
        return;
      }
      if (action === "delete") {
        if (!window.confirm("Delete this chat?")) return;
        await api.remove(id);
        if (id === sessionId) {
          remember(null);
          await loadSessions();
          await ensureSession();
        } else {
          await loadSessions();
        }
        return;
      }
      if (id) await openSession(id);
    });

    $("new-chat").addEventListener("click", async () => {
      await startEmptySession();
    });
    send.addEventListener("click", submit);
    stop.addEventListener("click", cancel);
    composer.addEventListener("input", autosize);
    composer.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        submit();
      }
    });
    document.addEventListener("keydown", (event) => {
      if (event.ctrlKey && event.key === ",") {
        event.preventDefault();
        location.hash = "#settings";
      }
    });

    const chips = $("empty-chips");
    for (const suggestion of SUGGESTIONS) {
      const chip = document.createElement("button");
      chip.className = "btn btn-ghost btn-xs border border-base-300";
      chip.textContent = suggestion;
      chip.addEventListener("click", () => {
        composer.value = suggestion;
        autosize();
        composer.focus();
      });
      chips.append(chip);
    }
  }

  return {
    start,
    ready: !!chatList,
    async show() {
      await loadSessions();
      if (!sessionId) await ensureSession();
      else await openSession(sessionId);
    },
    async refreshWorkspace() {
      try {
        const config = await api.config();
        $("workspace-name").textContent = config.workspace ? config.workspace.split("/").pop() : "no folder";
        $("workspace-chip").title = config.workspace ?? "No workspace";
      } catch {
        $("workspace-name").textContent = "no folder";
      }
    },
  };
}

