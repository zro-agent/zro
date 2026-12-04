// Every server call lives here, so the views only deal with data.
const zroApi = (() => {
  async function request(url, options = {}) {
    const response = await fetch(url, {
      ...options,
      // After the spread: a call's own headers must not drop the JSON content type.
      headers: options.body ? { "content-type": "application/json", ...options.headers } : options.headers,
    });
    if (!response.ok) {
      throw new Error((await response.text()) || `Request failed: ${response.status}`);
    }
    return response.status === 204 ? null : response.json();
  }

  const api = {
    sessions: () => request("/api/sessions"),
    messages: (id) => request(`/api/messages?session_id=${encodeURIComponent(id)}`),
    // A Lua module's scripts: [{file, content, changed, versions}]; 404 for other modules.
    scripts: (module) => request(`/api/modules/${encodeURIComponent(module)}/scripts`),
    restoreScript: (module, file, version) =>
      request(`/api/modules/${encodeURIComponent(module)}/scripts/${encodeURIComponent(file)}/restore`, {
        method: "POST",
        body: JSON.stringify({ version }),
      }),
    // The `/` commands modules offer this chat: [{name, description}].
    commands: (id) => request(`/api/sessions/${id}/commands`),
    // Replaces the chat's history with a model-written summary; returns {used, window} in tokens.
    compact: (id) => request(`/api/sessions/${id}/compact`, { method: "POST" }),
    newSession: () => request("/api/session", { method: "POST", body: "{}" }),
    rename: (id, title) =>
      request(`/api/sessions/${id}`, { method: "PATCH", body: JSON.stringify({ title }) }),
    remove: (id) => request(`/api/sessions/${id}`, { method: "DELETE" }),
    // {model}: the model new chats start with.
    config: () => request("/api/config"),
    saveConfig: (body) => request("/api/config", { method: "POST", body: JSON.stringify(body) }),
    // Providers: [{id, name, kind, auth, signed_in?, base_url, api_key (masked), default, shown_models}].
    // `auth` is "api_key" | "none" | "oauth"; `signed_in` (bool) is only there for "oauth" kinds. Each call
    // returns the new list. `name` is what people see; `id` is made from it by the server when added and
    // never changes.
    providers: () => request("/api/providers"),
    // The kinds a provider can be: [{id, label, auth, base_url ("fixed"|"optional"|"required"),
    // base_url_required, base_url_default, can_list_models, hint}].
    providerKinds: () => request("/api/provider-kinds"),
    // body: {name, kind?, base_url?, api_key?}. `kind` is an id from providerKinds (default
    // "openai-compatible") and only counts when adding: a provider's kind never changes. `base_url` may be
    // left out for a kind with its own address. A missing or empty api_key keeps the saved one.
    addProvider: (body) => request("/api/providers", { method: "POST", body: JSON.stringify(body) }),
    saveProvider: (id, body) =>
      request(`/api/providers/${encodeURIComponent(id)}`, { method: "PUT", body: JSON.stringify(body) }),
    // Which of a provider's models the chat picker offers: an array, or null for all of them.
    // Providers carry it as `shown_models`.
    setShownModels: (id, models) =>
      request(`/api/providers/${encodeURIComponent(id)}/shown-models`, { method: "PUT", body: JSON.stringify({ models }) }),
    // Subscription ("oauth") providers sign in with a device code, in the background. loginProvider starts
    // (or restarts) it and returns {state: "pending", verification_uri, user_code} once the code is known;
    // poll loginStatus until state is "signed_in" or "failed" ({error}); "signed_out" when nobody is.
    // logoutProvider cancels a sign-in under way and deletes the stored one.
    loginProvider: (id) => request(`/api/providers/${encodeURIComponent(id)}/login`, { method: "POST" }),
    loginStatus: (id) => request(`/api/providers/${encodeURIComponent(id)}/login`),
    logoutProvider: (id) => request(`/api/providers/${encodeURIComponent(id)}/login`, { method: "DELETE" }),
    removeProvider: (id) => request(`/api/providers/${encodeURIComponent(id)}`, { method: "DELETE" }),
    makeDefaultProvider: (id) =>
      request(`/api/providers/${encodeURIComponent(id)}/default`, { method: "POST" }),
    // Models of a saved provider (the default when no id); an unreachable provider gives [].
    models: (provider = "") =>
      request(`/api/models?provider=${encodeURIComponent(provider)}`).then((reply) => reply.models ?? []),
    // Asks a provider for its models; a failure throws the reply's error.
    // body: {provider?, api_key?, provider_url?}; unsaved form values win over the saved provider.
    probeModels: (body) =>
      request("/api/models", { method: "POST", body: JSON.stringify(body) }).then((reply) => {
        if (reply.error) throw new Error(reply.error);
        return reply.models ?? [];
      }),
    mainAgent: () => request("/api/agent"),
    agentDefaults: () => request("/api/agent/default"),
    saveMainAgent: (body) => request("/api/agent", { method: "PUT", body: JSON.stringify(body) }),
    // Folders chats may work in: {workspaces: [path], default: path|null}.
    workspaces: () => request("/api/workspaces"),
    addWorkspace: (path) => request("/api/workspaces", { method: "POST", body: JSON.stringify({ path }) }),
    removeWorkspace: (path) => request(`/api/workspaces?path=${encodeURIComponent(path)}`, { method: "DELETE" }),
    setDefaultWorkspace: (path) => request("/api/workspaces/default", { method: "PUT", body: JSON.stringify({ path }) }),
    // One chat's folder; "" means none. The chat's current one is `workspace` in api.sessions().
    setChatWorkspace: (id, path) => request(`/api/sessions/${id}`, { method: "PATCH", body: JSON.stringify({ workspace: path }) }),
    browse: (path) => request(`/api/workspace?path=${encodeURIComponent(path || "")}`),
    tools: () => request("/api/tools"),
    modules: () => request("/api/modules"),
    reloadModules: () => request("/api/modules", { method: "POST" }),
    // Starts a turn and returns at once; read the answer with followTurn.
    send: (body) => request("/api/chat", { method: "POST", body: JSON.stringify(body) }),
    cancel: (id) =>
      request(`/api/chat/cancel?session_id=${encodeURIComponent(id)}`, { method: "POST" }),
  };

  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

  // Follows the running turn of a chat: yields {type: "user"|"tool"|"delta"|"error", data}
  // from its start, and returns after "done" (or at once if nothing is running). The turn
  // lives on the server, so a dropped connection resumes where it stopped.
  async function* followTurn(sessionId) {
    let seen = 0;
    for (let failures = 0; ; ) {
      let reader;
      try {
        const response = await fetch(`/api/chat/stream?session_id=${encodeURIComponent(sessionId)}&from=${seen}`);
        if (response.status === 204) return;
        if (!response.ok) throw new Error((await response.text()) || "Could not follow the reply.");

        reader = response.body.getReader();
        const decoder = new TextDecoder();
        let buffer = "";
        for (;;) {
          const { value, done } = await reader.read();
          if (done) break;
          buffer += decoder.decode(value, { stream: true });
          // Events are separated by a blank line; every data field is JSON.
          let split;
          while ((split = buffer.indexOf("\n\n")) !== -1) {
            const raw = buffer.slice(0, split);
            buffer = buffer.slice(split + 2);
            const event = { type: "", data: "" };
            for (const line of raw.split("\n")) {
              if (line.startsWith("event:")) event.type = line.slice(6).trim();
              else if (line.startsWith("data:")) event.data += line.slice(5).replace(/^ /, "");
            }
            if (!event.type) continue; // a keep-alive comment
            failures = 0;
            seen += 1;
            if (event.type === "done") return;
            yield { type: event.type, data: JSON.parse(event.data) };
          }
        }
        throw new Error("The connection closed before the reply ended.");
      } catch (error) {
        if (++failures >= 5) throw error;
        await sleep(1000);
      } finally {
        // Also runs when the caller stops following, so no connection is left open.
        reader?.cancel().catch(() => {});
      }
    }
  }

  return { api, followTurn };
})();
