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
