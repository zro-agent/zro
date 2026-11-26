import { marked } from "marked";

// Model output is untrusted enough that raw HTML in it is shown as text.
const renderer = new marked.Renderer();
renderer.html = ({ text }) => escapeHtml(text);

function escapeHtml(text) {
  return String(text).replace(/[&<>"']/g, (char) => ({
    "&": "&amp;",
    "<": "&lt;",
    ">": "&gt;",
    '"': "&quot;",
    "'": "&#39;",
  })[char]);
}

marked.setOptions({ renderer, gfm: true, breaks: true });

export function markdown(text) {
  try {
    return marked.parse(text ?? "");
  } catch {
    return escapeHtml(text ?? "");
  }
}
