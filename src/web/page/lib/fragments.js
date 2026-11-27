// Fetches the HTML fragments in fragments/ and parses them into detached nodes.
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
    return template.content;
  }

  return { load };
})();
