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
