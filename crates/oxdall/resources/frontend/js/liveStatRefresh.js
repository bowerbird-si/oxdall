const statsQueue = [...document.querySelectorAll(".livestats-container")];
setInterval(async () => {
  if (document.hidden || !statsQueue.length) return;
  const tile = statsQueue.shift();
  try {
    const response = await request(`${base}/get_stats/${encodeURIComponent(tile.dataset.id)}`);
    if (!response.ok) throw new Error();
    const { counters, status } = await response.json();
    tile.replaceChildren();
    if (counters) for (const [key,label] of [["leech","downloading"],["seeds","completed"],["download","B/s down"],["upload","B/s up"]]) {
      const value = document.createElement("span");
      value.textContent = `${counters[key]} ${label}`;
      tile.append(value);
    }
    setTimeout(() => statsQueue.push(tile), status === "active" ? 5000 : 30000);
  } catch {
    setTimeout(() => statsQueue.push(tile), 30000);
  }
}, 1000);
