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
    newSession: () => request("/api/session", { method: "POST", body: "{}" }),
    rename: (id, title) =>
      request(`/api/sessions/${id}`, { method: "PATCH", body: JSON.stringify({ title }) }),
    remove: (id) => request(`/api/sessions/${id}`, { method: "DELETE" }),
    config: () => request("/api/config"),
    saveConfig: (body) => request("/api/config", { method: "POST", body: JSON.stringify(body) }),
    models: () => request("/api/models").then((reply) => reply.models ?? []),
    mainAgent: () => request("/api/agent"),
    saveMainAgent: (body) => request("/api/agent", { method: "PUT", body: JSON.stringify(body) }),
    browse: (path) => request(`/api/workspace?path=${encodeURIComponent(path || "")}`),
    tools: () => request("/api/tools"),
    extensions: () => request("/api/extensions"),
    reloadExtensions: () => request("/api/extensions", { method: "POST" }),
    cancel: (id) =>
      request(`/api/chat/cancel?session_id=${encodeURIComponent(id)}`, { method: "POST" }),
  };

  // Streamed turn: yields {type: "session"|"delta"|"error"} and resolves on "done".
  async function* streamReply({ sessionId, message, model }) {
    const query = new URLSearchParams({ message });
    if (sessionId) query.set("session_id", sessionId);
    if (model) query.set("model", model);

    const response = await fetch(`/api/chat/stream?${query}`);
    if (!response.ok) throw new Error((await response.text()) || "The reply could not start.");

    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    for (;;) {
      const { value, done } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      // Events are separated by a blank line; data lines hold the payload.
      let split;
      while ((split = buffer.indexOf("\n\n")) !== -1) {
        const raw = buffer.slice(0, split);
        buffer = buffer.slice(split + 2);
        const event = { type: "delta", data: "" };
        for (const line of raw.split("\n")) {
          if (line.startsWith("event:")) event.type = line.slice(6).trim();
          else if (line.startsWith("data:")) event.data += (event.data ? "\n" : "") + line.slice(5).replace(/^ /, "");
        }
        if (event.type === "done") return;
        yield event;
      }
    }
  }

  return { api, streamReply };
})();
