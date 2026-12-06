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
