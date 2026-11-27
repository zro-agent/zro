// Fetches the HTML fragments in fragments/ and parses each into the element it starts with.
// Returning the element rather than the DocumentFragment keeps callers off NodeList
// iteration, which some engines do not expose on a template's content.
const zroFragments = (() => {
  const cache = new Map();

  async function load(name) {
    if (!cache.has(name)) {
      cache.set(
        name,
        fetch(`/assets/fragments/${name}.html`).then((response) => {
          if (!response.ok) throw new Error(`Could not load ${name}.html: ${response.status}`);
          return response.text();
        }),
      );
    }
    const template = document.createElement("template");
    template.innerHTML = (await cache.get(name)).trim();
    const element = template.content.firstElementChild;
    if (!element) throw new Error(`${name}.html holds no element`);
    return element;
  }

  return { load };
})();
