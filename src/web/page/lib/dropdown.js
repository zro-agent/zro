// The app's one dropdown: a button + listbox, or with `editable` a text input + suggestions.
//
//   const dd = zroDropdown.create({ label, options, value, placeholder, editable, attrs, onChange });
//   options: [{ value, label, title?, hint?, disabled? }] and/or { group: "Name", options: [...] }
//   dd.element      root to insert into the page
//   dd.setOptions(options)   dd.setValue(v)   dd.getValue()   dd.setDisabled(bool)
//   onChange(value) fires on user changes only (picking, or typing when editable).
//   attrs: extra attributes for the trigger (id, name, required...) so forms and labels can reach it.
const zroDropdown = (() => {
  const MAX_HEIGHT = 260;
  const GAP = 4;
  const MARGIN = 8;
  let uid = 0;
  let current = null; // the one open dropdown, if any

  const el = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  };

  document.addEventListener("pointerdown", (event) => {
    if (current && !current.root.contains(event.target)) current.close();
  });
  window.addEventListener("resize", () => current?.place());
  window.addEventListener("scroll", (event) => {
    if (current && !current.list.contains(event.target)) current.close();
  }, true);

  function create({ label, options = [], value = "", placeholder = "", editable = false, attrs = {}, onChange = () => {} }) {
    const id = `dd-${++uid}`;
    const root = el("div", "dd");
    const list = el("ul", "dd-list");
    list.id = `${id}-list`;
    list.setAttribute("role", "listbox");
    list.setAttribute("aria-label", label);
    list.hidden = true;

    const trigger = editable ? el("input", "dd-trigger") : el("button", "dd-trigger");
    const text = editable ? trigger : el("span", "dd-text");
    for (const [name, attr] of Object.entries(attrs)) trigger.setAttribute(name, attr === true ? "" : attr);
    trigger.setAttribute("role", "combobox");
    trigger.setAttribute("aria-haspopup", "listbox");
    trigger.setAttribute("aria-expanded", "false");
    trigger.setAttribute("aria-controls", list.id);
    trigger.setAttribute("aria-label", label);
    if (editable) {
      trigger.autocomplete = "off";
      trigger.setAttribute("aria-autocomplete", "list");
      trigger.placeholder = placeholder;
      root.append(trigger, el("span", "dd-caret"));
    } else {
      trigger.type = "button";
      const caret = el("span", "dd-caret");
      caret.setAttribute("aria-hidden", "true");
      trigger.append(text, caret);
      root.append(trigger);
    }
    root.append(list);

    let groups = [];
    let shown = []; // [{ option, node }] in display order
    let active = -1;
    let typed = false; // editable: filter the suggestions only once the user has typed
    let picking = false;
    let buffer = "";
    let bufferTimer;
    let selected = value; // non-editable only; an editable one's value is its input's text

    const all = () => groups.flatMap((group) => group.options);
    const isOpen = () => !list.hidden;

    function setOptions(next) {
      groups = [];
      for (const entry of next) {
        if (entry.group !== undefined) groups.push({ name: entry.group, options: entry.options });
        else if (groups.length && groups.at(-1).name === null) groups.at(-1).options.push(entry);
        else groups.push({ name: null, options: [entry] });
      }
      showSelected();
      if (isOpen()) render();
    }

    function showSelected() {
      if (editable) return;
      const match = all().find((option) => option.value === selected);
      text.textContent = match?.label ?? placeholder;
      text.classList.toggle("dd-placeholder", !match);
      trigger.title = match ? (match.title ?? match.label) : label;
    }

    function render() {
      const query = editable && typed ? trigger.value.trim().toLowerCase() : "";
      const chosen = api.getValue();
      shown = [];
      list.replaceChildren();
      for (const group of groups) {
        const nodes = [];
        for (const option of group.options) {
          if (query && !`${option.label} ${option.value}`.toLowerCase().includes(query)) continue;
          const node = el("li", "dd-option");
          node.id = `${id}-${shown.length}`;
          node.setAttribute("role", "option");
          node.setAttribute("aria-selected", String(option.value === chosen));
          node.title = option.title ?? option.label;
          node.append(el("span", "dd-label", option.label));
          if (option.hint) node.append(el("span", "dd-hint", option.hint));
          if (option.disabled) node.setAttribute("aria-disabled", "true");
          else {
            node.addEventListener("click", () => pick(option));
            node.addEventListener("mousemove", () => highlight(shown.findIndex((item) => item.node === node)));
          }
          shown.push({ option, node });
          nodes.push(node);
        }
        if (nodes.length && group.name !== null) {
          const heading = el("li", "dd-group", group.name);
          heading.setAttribute("role", "presentation");
          nodes.unshift(heading);
        }
        list.append(...nodes);
      }
      const current = shown.findIndex((item) => item.option.value === chosen && !item.option.disabled);
      highlight(current >= 0 ? current : shown.findIndex((item) => !item.option.disabled));
      list.hidden = !shown.length;
      place();
    }

    function highlight(index) {
      active = index;
      shown.forEach((item, i) => item.node.classList.toggle("dd-active", i === index));
      if (index < 0) return trigger.removeAttribute("aria-activedescendant");
      trigger.setAttribute("aria-activedescendant", shown[index].node.id);
      shown[index].node.scrollIntoView({ block: "nearest" });
    }

    // Moves to the next enabled option in a direction, or to an end of the list.
    function step(direction, from = active) {
      for (let i = from + direction; i >= 0 && i < shown.length; i += direction) {
        if (!shown[i].option.disabled) return highlight(i);
      }
    }

    // Fixed to the viewport so no overflow clips it; flips up when the space below is too small.
    function place() {
      if (list.hidden) return;
      const box = root.getBoundingClientRect();
      const width = document.documentElement.clientWidth;
      list.style.minWidth = `${box.width}px`;
      list.style.maxHeight = `${MAX_HEIGHT}px`;
      const below = innerHeight - box.bottom - GAP - MARGIN;
      const above = box.top - GAP - MARGIN;
      const up = list.offsetHeight > below && above > below;
      const height = Math.min(list.offsetHeight, up ? above : below);
      list.style.maxHeight = `${Math.min(MAX_HEIGHT, up ? above : below)}px`;
      list.style.top = `${up ? box.top - GAP - height : box.bottom + GAP}px`;
      list.style.left = `${Math.max(MARGIN, Math.min(box.left, width - list.offsetWidth - MARGIN))}px`;
    }

    function open() {
      if (isOpen() || trigger.disabled) return;
      current?.close();
      current = internals;
      trigger.setAttribute("aria-expanded", "true");
      render();
    }

    function close() {
      if (current === internals) current = null;
      list.hidden = true;
      typed = false;
      trigger.setAttribute("aria-expanded", "false");
      trigger.removeAttribute("aria-activedescendant");
    }

    function pick(option) {
      const changed = option.value !== api.getValue();
      if (editable) {
        // The event lets a surrounding form notice the change.
        picking = true;
        trigger.value = option.value;
        trigger.dispatchEvent(new Event("input", { bubbles: true }));
        picking = false;
      } else {
        selected = option.value;
        showSelected();
      }
      close();
      trigger.focus();
      if (changed) onChange(option.value);
    }

    function typeAhead(key) {
      buffer += key.toLowerCase();
      clearTimeout(bufferTimer);
      bufferTimer = setTimeout(() => (buffer = ""), 700);
      open();
      const start = buffer.length > 1 ? active : active + 1;
      const order = Array.from(shown, (_, i) => (start + i) % shown.length);
      const hit = order.find((i) => !shown[i].option.disabled && shown[i].option.label.toLowerCase().startsWith(buffer));
      if (hit !== undefined) highlight(hit);
    }

    trigger.addEventListener("keydown", (event) => {
      const { key } = event;
      if (key === "Tab") return close();
      if (key === "Escape") {
        if (!isOpen()) return;
        event.preventDefault();
        close();
        return trigger.focus();
      }
      if (key === "ArrowDown" || key === "ArrowUp") {
        event.preventDefault();
        if (!isOpen()) return open();
        return step(key === "ArrowDown" ? 1 : -1);
      }
      if (isOpen() && (key === "Home" || key === "End") && !editable) {
        event.preventDefault();
        return key === "Home" ? step(1, -1) : step(-1, shown.length);
      }
      if (key === "Enter" || (key === " " && !editable)) {
        if (isOpen() && active >= 0) {
          event.preventDefault();
          return pick(shown[active].option);
        }
        if (!editable) {
          event.preventDefault();
          return open();
        }
      }
      if (!editable && key.length === 1 && key !== " " && !event.ctrlKey && !event.metaKey && !event.altKey) typeAhead(key);
    });

    // Focus leaving the control (Tab, click elsewhere) closes it; clicks on the list keep focus here.
    root.addEventListener("focusout", (event) => {
      if (!root.contains(event.relatedTarget)) close();
    });
    list.addEventListener("mousedown", (event) => event.preventDefault());

    if (editable) {
      trigger.value = value;
      trigger.addEventListener("click", open);
      trigger.addEventListener("input", () => {
        if (picking) return;
        typed = true;
        if (isOpen()) render();
        else open();
        onChange(trigger.value);
      });
    } else {
      trigger.addEventListener("click", () => (isOpen() ? close() : open()));
    }

    const internals = { root, list, close, place };
    const api = {
      element: root,
      setOptions,
      setValue(next) {
        if (editable) trigger.value = next;
        else selected = next;
        showSelected();
        if (isOpen()) render();
      },
      getValue: () => (editable ? trigger.value : selected),
      setDisabled(disabled) {
        trigger.disabled = disabled;
        if (disabled) close();
      },
    };
    setOptions(options);
    return api;
  }

  return { create };
})();
