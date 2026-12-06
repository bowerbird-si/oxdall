(() => {
"use strict";
const base = document.body.dataset.base || "";
const csrf = document.querySelector('meta[name="csrf-token"]')?.content;
if (csrf && window.jQuery) {
  window.jQuery.ajaxSetup({
    beforeSend(xhr, settings) {
      if (!settings.crossDomain && !/^(GET|HEAD)$/i.test(settings.type)) {
        xhr.setRequestHeader("X-CSRF-TOKEN", csrf);
      }
    },
  });
}

function request(path, options = {}) {
  const url = new URL(path, location.origin);
  if (url.origin !== location.origin) throw new Error("Untrusted dashboard URL");
  const headers = new Headers(options.headers || {});
  if (!/^(GET|HEAD)$/i.test(options.method || "GET")) headers.set("X-CSRF-TOKEN", csrf);
  return fetch(url, { credentials: "same-origin", ...options, headers });
}
function postJson(path, data) {
  return request(path, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(data) });
}

const background = document.getElementById("app")?.dataset.background;
if (background) {
  const url = new URL(background, location.origin);
  if (url.origin === location.origin) document.getElementById("app").style.backgroundImage = `url("${url.href.replaceAll('"', "%22")}")`;
}

for (const form of document.querySelectorAll('form[enctype="multipart/form-data"]')) {
  form.addEventListener("submit", async event => {
    event.preventDefault();
    const status = document.createElement("output");
    status.setAttribute("role", "status");
    form.querySelector(".request-status")?.remove();
    status.classList.add("request-status");
    form.append(status);
    try {
      const response = await request(form.action, { method: "POST", body: new FormData(form) });
      if (!response.ok) throw new Error(String(response.status));
      if (response.redirected) location.assign(response.url);
    } catch (error) {
      status.textContent = "Could not save this form.";
    }
  });
}

const editor = document.querySelector("#item-form");
if (editor) {
  const app = editor.elements.appid;
  const config = editor.querySelector("#application-config");
  const note = editor.querySelector("#unported-app");
  const controls = () => [...config.querySelectorAll("[name]")];
  const keyOf = field => field.name.slice(7, -1);
  let generation = 0;
  let storedItem = false;
  let loading = false;
  let dirty = false;

  async function loadApp() {
    const current = ++generation;
    config.replaceChildren();
    config.hidden = true;
    storedItem = false;
    dirty = false;
    loading = !!app.value;
    if (!app.value) { note.hidden = true; return; }
    try {
      const response = await postJson(`${base}/appload`, { app: app.value, item_id: editor.dataset.id || null });
      if (!response.ok || current !== generation) return;
      const data = await response.json();
      if (current !== generation) return;
      note.hidden = !data.enhanced || !!data.custom;
      if (!data.custom) return;
      const view = await request(`${base}/view/${encodeURIComponent(data.custom)}`);
      if (!view.ok || current !== generation) return;
      const fragment = await view.text();
      if (current !== generation) return;
      // This is the server's allowlisted, auto-escaped configuration partial.
      config.innerHTML = fragment;
      storedItem = Object.hasOwn(data, "appvalue");
      let saved = data.appvalue;
      if (typeof saved === "string") {
        try { saved = JSON.parse(saved); } catch { saved = null; }
      }
      if (!saved || typeof saved !== "object" || Array.isArray(saved)) saved = {};
      for (const field of controls()) {
        const value = saved[keyOf(field)];
        if (field.type === "checkbox") {
          field.checked = [true, 1, "1", "true", "on"].includes(value ?? field.value);
        } else if (field.multiple) {
          for (const option of field.options) option.selected = Array.isArray(value) && value.includes(option.value);
        } else if (field.type !== "password") {
          field.value = value == null ? field.dataset.default ?? field.value : String(value);
        }
      }
      config.hidden = false;
    } catch {
      if (current === generation) config.hidden = true;
    } finally {
      if (current === generation) loading = false;
    }
  }

  app.addEventListener("change", loadApp);
  config.addEventListener("input", () => { dirty = true; });
  editor.addEventListener("formdata", ({formData}) => {
    for (const field of controls()) {
      if (!dirty || loading) formData.delete(field.name);
      else if (field.type === "checkbox") formData.set(field.name, field.checked ? "1" : "0");
      else if (field.multiple && !field.selectedOptions.length) formData.set(field.name, "");
    }
  });
  config.addEventListener("click", async event => {
    if (event.target.id !== "test_config") return;
    const status = config.querySelector("#config-result");
    const values = Object.fromEntries(controls().map(field => [
      keyOf(field),
      field.multiple ? [...field.selectedOptions].map(option => option.value)
        : field.type === "checkbox" ? field.checked : field.value,
    ]));
    try {
      const response = await postJson(`${base}/test_config`, {
        ...values, appid: app.value, item_id: storedItem ? editor.dataset.id : null,
        url: editor.elements.url.value,
      });
      status.textContent = response.ok ? "Connection successful." : "Connection failed.";
    } catch {
      status.textContent = "Connection failed.";
    }
  });
  editor.querySelector("[data-lookup]").addEventListener("click", async event => {
    const button = event.currentTarget;
    try {
      const encoded = btoa(String.fromCharCode(...new TextEncoder().encode(editor.elements.url.value)))
        .replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/g, "");
      const response = await request(`${base}/items/websitelookup/${encoded}`);
      if (!response.ok) throw new Error();
      const {title} = await response.json();
      if (title) editor.elements.title.value = title;
    } catch {
      button.textContent = "Could not look up website title";
    }
  });
  editor.elements.icon.addEventListener("change", () => {
    const image = editor.querySelector(".upload-preview") || document.createElement("img");
    const raw = editor.elements.icon.value;
    image.alt = "";
    image.classList.add("upload-preview");
    image.removeAttribute("src");
    // Remote icons are fetched by the server, not sent to the browser on input.
    if (/^(icons|supportedapps)\/[a-z\d][a-z\d_.\/-]*$/i.test(raw) && !raw.split("/").includes("..")) {
      image.src = `${base}/storage/${raw.split("/").map(encodeURIComponent).join("/")}`;
      editor.elements.icon.after(image);
    }
  });
  loadApp();
}

const sortable = document.querySelector("#sortable");
if (sortable) {
  let dragged;
  sortable.addEventListener("dragstart", event => {
    dragged = event.target.closest("[draggable=true]");
    if (dragged) {
      event.dataTransfer.setData("text/plain", dragged.dataset.id);
      dragged.classList.add("dragging");
    }
  });
  sortable.addEventListener("dragend", () => { dragged?.classList.remove("dragging"); dragged = null; });
  sortable.addEventListener("dragover", event => { if (dragged) event.preventDefault(); });
  sortable.addEventListener("drop", async event => {
    const tile = event.target.closest(".item-container");
    if (!dragged || !tile || dragged === tile) return;
    if (tile.dataset.dropTag && !dragged.dataset.dropTag) {
      event.preventDefault();
      try {
        const tag = encodeURIComponent(tile.dataset.dropTag);
        const item = encodeURIComponent(dragged.dataset.id);
        const result = await postJson(`${base}/tag/add/${tag}/${item}`, {});
        if (result.ok) location.reload();
      } catch { /* Leave the dashboard unchanged on a failed move. */ }
      return;
    }
    if (dragged.parentNode !== tile.parentNode) return;
    event.preventDefault();
    tile.before(dragged);
    const order = [...sortable.querySelectorAll(".item-container")].map(tile => Number(tile.dataset.id));
    try {
      if (!(await postJson(sortable.dataset.order, {order})).ok) location.reload();
    } catch { location.reload(); }
  });
}

const searchForm = document.querySelector(".searchform form");
if (searchForm) {
  const input = searchForm.elements.q;
  const suggestions = document.querySelector("#search-suggestions");
  const tiles = document.querySelectorAll(".item-container[data-name]");
  let pending;
  let version = 0;
  const filterTiles = () => {
    const q = input.value.toLocaleLowerCase();
    tiles.forEach(tile => { tile.hidden = !tile.dataset.name.toLocaleLowerCase().includes(q); });
  };
  input.addEventListener("input", () => {
    clearTimeout(pending);
    const current = ++version;
    if (searchForm.elements.provider.value === "tiles") { filterTiles(); return; }
    pending = setTimeout(async () => {
      const query = new URLSearchParams({ provider: searchForm.elements.provider.value, q: input.value });
      try {
        const response = await request(`${base}/search/autocomplete?${query}`);
        if (!response.ok) return;
        const data = await response.json();
        if (current !== version) return;
        suggestions.replaceChildren(...data.map(value => {
          const option = document.createElement("option");
          option.value = value;
          return option;
        }));
      } catch { /* Autocomplete is optional. */ }
    }, 250);
  });
  searchForm.addEventListener("submit", event => {
    if (searchForm.elements.provider.value === "tiles") { event.preventDefault(); filterTiles(); }
  });
  const q = new URLSearchParams(location.search).get("q");
  if (q) { input.value = q; filterTiles(); }
}
const importer = document.getElementById("item-import");
if (importer) {
  const list = document.getElementById("import-preview");
  const status = document.getElementById("import-result");
  importer.addEventListener("submit", async event => {
    event.preventDefault();
    const file = importer.querySelector('input[type="file"]').files[0];
    if (!file || file.size > 1024 * 1024) { status.textContent = "Choose a JSON file under 1 MiB."; return; }
    list.replaceChildren();
    try {
      const data = JSON.parse(await file.text());
      const rows = Array.isArray(data) ? data : [data];
      if (rows.length > 500) throw new Error();
      for (const row of rows) {
        const item = document.createElement("li");
        item.textContent = typeof row?.title === "string" ? row.title : "Untitled item";
        list.append(item);
      }
      const response = await postJson(document.body.dataset.export, data);
      status.textContent = response.ok ? "Import complete." : "Import rejected. Check the file format and item URLs.";
    } catch {
      status.textContent = "Could not import this file.";
    }
  });
}
// Quick launcher: Cmd/Ctrl+K (or the button on touch devices) opens an overlay
// that finds any app, pinned or not and on any page, and can fall back to a web
// search. The markup and strings come from resources/views/partials/quicklauncher.
const root = document.getElementById("quicklauncher");

if (root) {
  const base = document.body.dataset.base + "/";
  const input = root.querySelector(".quicklauncher-input");
  const list = root.querySelector(".quicklauncher-list");
  const button = document.getElementById("quicklauncher-button");
  const { user, loading, error, noResults, searchWeb } = root.dataset;
  const searchIcon = document.getElementById("quicklauncher-search-icon");

  // Cmd on Apple platforms, where Ctrl+K is the system "kill line" shortcut
  const isApple = /Mac|iPhone|iPad/.test(navigator.platform);

  // Per Heimdall user, as users can share a browser
  const RECENT_KEY = `heimdall.quicklauncher.recent.${user}`;
  const RECENT_MAX = 8;
  const RESULTS_MAX = 8;

  let data = null; // { items, fallback, target } once /search/items has loaded
  let status = "idle"; // idle | loading | loaded | failed (failed retries on open)
  let opener = null; // what had focus before the launcher opened
  let results = [];
  let selected = 0;

  const isOpen = () => root.classList.contains("open");

  const el = (tag, className, text) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  };

  // localStorage can be missing or throw (private windows, blocked storage),
  // and the launcher must still work without it.
  const loadRecent = () => {
    try {
      const ids = JSON.parse(localStorage.getItem(RECENT_KEY));
      return Array.isArray(ids) ? ids : [];
    } catch (e) {
      return [];
    }
  };

  const saveRecent = (id) => {
    try {
      const ids = [id, ...loadRecent().filter((x) => x !== id)];
      localStorage.setItem(
        RECENT_KEY,
        JSON.stringify(ids.slice(0, RECENT_MAX))
      );
    } catch (e) {
      // Nothing to do
    }
  };

  const score = (item, q) => {
    const title = item.title.toLowerCase();
    if (title === q) return 100;
    if (title.startsWith(q)) return 80;
    if (title.split(/[\s._-]+/).some((word) => word.startsWith(q))) return 60;
    if (title.includes(q)) return 40;
    if (item.tags.some((tag) => tag.toLowerCase().includes(q))) return 20;
    if ((item.url || "").toLowerCase().includes(q)) return 10;
    return 0;
  };

  const search = (q) => {
    const query = q.trim().toLowerCase();
    const items = data ? data.items : [];
    if (!query) {
      // Recently opened first (apps since deleted are skipped), then the rest
      // in dashboard order.
      const recent = loadRecent()
        .map((id) => items.find((item) => item.id === id))
        .filter(Boolean);
      return recent.concat(items.filter((item) => !recent.includes(item)));
    }
    return items
      .map((item) => ({ item, s: score(item, query) }))
      .filter((r) => r.s > 0)
      .sort((a, b) => b.s - a.s)
      .map((r) => r.item)
      .slice(0, RESULTS_MAX);
  };

  const close = (restoreFocus = true) => {
    root.classList.remove("open");
    root.hidden = true;
    input.setAttribute("aria-expanded", "false");
    input.blur();
    if (restoreFocus && opener) opener.focus();
    opener = null;
  };

  // Follow a link the way a tile does, so the link-target setting behaves the
  // same (including reusing a named window).
  const go = (url, target) => {
    close(false);
    const link = el("a");
    link.href = url;
    link.target = target;
    link.rel = "noopener noreferrer";
    // Attached while clicking: some browsers ignore clicks on detached links.
    document.body.appendChild(link);
    link.click();
    link.remove();
  };

  const activate = () => {
    const row = results[selected];
    if (!row) return;
    if (row.type === "app") {
      saveRecent(row.item.id);
      if (row.item.url) go(row.item.url, data.target);
    } else {
      const { fallback } = data;
      const q = encodeURIComponent(input.value.trim());
      go(
        `${fallback.url}?provider=${encodeURIComponent(
          fallback.provider
        )}&q=${q}`,
        data.target
      );
    }
  };

  const select = (index) => {
    selected = index;
    list.querySelectorAll(".quicklauncher-row").forEach((row, i) => {
      row.classList.toggle("active", i === index);
      row.setAttribute("aria-selected", i === index);
      if (i === index) input.setAttribute("aria-activedescendant", row.id);
    });
  };

  const appRow = (item) => {
    const icon = el("span", "quicklauncher-icon");
    icon.style.backgroundColor = item.colour || "";
    const img = el("img");
    if (item.icon) img.src = item.icon;
    img.alt = "";
    icon.appendChild(img);
    return [
      icon,
      el("span", "quicklauncher-title", item.title),
      ...(item.tags.length
        ? [el("span", "quicklauncher-tags", item.tags.join(", "))]
        : []),
    ];
  };

  const webRow = (fallback, q) => {
    const icon = el("span", "quicklauncher-icon");
    icon.appendChild(searchIcon.content.cloneNode(true));
    // Function replacers: the query is user input and may contain "$" patterns.
    const text = searchWeb
      .replace(":provider", () => fallback.name)
      .replace(":query", () => q);
    return [icon, el("span", "quicklauncher-title", text)];
  };

  const render = () => {
    const q = input.value.trim();
    results = search(q).map((item) => ({ type: "app", item }));
    if (q && data && data.fallback) results.push({ type: "web" });
    selected = Math.min(selected, Math.max(results.length - 1, 0));
    list.textContent = "";
    input.removeAttribute("aria-activedescendant");

    if (!results.length) {
      const messages = { loaded: noResults, failed: error };
      list.appendChild(
        el("div", "quicklauncher-empty", messages[status] || loading)
      );
      return;
    }

    results.forEach((row, i) => {
      const li = el("div", "quicklauncher-row");
      li.id = `quicklauncher-option-${i}`;
      li.setAttribute("role", "option");
      (row.type === "app"
        ? appRow(row.item)
        : webRow(data.fallback, q)
      ).forEach((node) => li.appendChild(node));
      li.dataset.index = i;
      list.appendChild(li);
    });
    select(selected);
  };

  const load = () => {
    status = "loading";
    fetch(`${base}search/items`, {
      headers: { Accept: "application/json" },
      credentials: "same-origin",
    })
      .then((response) => {
        // A login redirect ends up as an HTML page, which is not usable.
        const type = response.headers.get("content-type") || "";
        if (!response.ok || !type.includes("json")) throw new Error();
        return response.json();
      })
      .then((json) => {
        data = json;
        status = "loaded";
      })
      .catch(() => {
        status = "failed";
      })
      .then(() => {
        if (isOpen()) render();
      });
  };

  const open = () => {
    // Reordering mode: tiles are being dragged, so stay out of the way
    if (document.getElementById("app").classList.contains("header")) return;
    if (status === "idle" || status === "failed") load();
    opener = document.activeElement;
    input.value = "";
    selected = 0;
    root.hidden = false;
    root.classList.add("open");
    input.setAttribute("aria-expanded", "true");
    render();
    input.focus();
  };

  root.addEventListener("mousedown", (e) => {
    if (e.target === root) close();
  });

  input.addEventListener("input", () => {
    selected = 0;
    render();
  });

  // One pair of listeners for all rows
  const rowIndex = (e) => {
    const row = e.target.closest(".quicklauncher-row");
    return row ? Number(row.dataset.index) : -1;
  };

  // Scrolling the list with the arrow keys moves rows under a resting pointer,
  // and some browsers report that as a mouse move. Only follow a real move.
  let pointer = { x: -1, y: -1 };
  list.addEventListener("mousemove", (e) => {
    if (e.clientX === pointer.x && e.clientY === pointer.y) return;
    pointer = { x: e.clientX, y: e.clientY };
    const i = rowIndex(e);
    if (i >= 0 && i !== selected) select(i);
  });

  list.addEventListener("click", (e) => {
    const i = rowIndex(e);
    if (i < 0) return;
    selected = i;
    activate();
  });

  button.appendChild(searchIcon.content.cloneNode(true));
  button.addEventListener("click", () => open());

  // Capture phase, so keys typed into the overlay never reach the page-level
  // handlers (keyBindings.js steals focus on "/", app.js hides things on Esc).
  document.addEventListener(
    "keydown",
    (e) => {
      if (
        (isApple ? e.metaKey : e.ctrlKey) &&
        !e.altKey &&
        (e.key || "").toLowerCase() === "k"
      ) {
        e.preventDefault();
        e.stopPropagation();
        if (isOpen()) close();
        else open();
        return;
      }
      if (!isOpen()) return;
      e.stopPropagation();
      if (e.key === "Tab") {
        // The input is the only control, so keep focus from leaving the dialog
        e.preventDefault();
      } else if (e.key === "Escape") {
        e.preventDefault();
        close();
      } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const n = results.length;
        if (!n) return;
        select((selected + (e.key === "ArrowDown" ? 1 : n - 1)) % n);
        list.querySelector(".active").scrollIntoView({ block: "nearest" });
      } else if (e.key === "Enter" && !e.isComposing) {
        e.preventDefault();
        activate();
      }
    },
    true
  );
}
const statsQueue = [...document.querySelectorAll(".livestats-container")];
setInterval(async () => {
  if (document.hidden || !statsQueue.length) return;
  const tile = statsQueue.shift();
  try {
    const response = await request(`${base}/get_stats/${encodeURIComponent(tile.dataset.id)}`);
    if (!response.ok) throw new Error();
    const { pairs, status } = await response.json();
    tile.replaceChildren();
    if (pairs?.length) {
      const list = document.createElement("ul");
      list.className = "livestats";
      for (const pair of pairs) {
        const row = document.createElement("li");
        const label = document.createElement("span");
        const value = document.createElement("strong");
        label.className = "title";
        label.textContent = pair.label;
        value.textContent = pair.value;
        row.append(label, " ", value);
        list.append(row);
      }
      tile.append(list);
    }
    setTimeout(() => statsQueue.push(tile), status === "active" ? 5000 : 30000);
  } catch {
    setTimeout(() => statsQueue.push(tile), 30000);
  }
}, 1000);

})();
