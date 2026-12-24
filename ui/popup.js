// Popup page. All text arrives from Rust already localized; this file only renders it.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

function applyStrings(strings) {
  for (const el of document.querySelectorAll("[data-t]")) {
    const text = strings[el.dataset.t];
    if (text) el.textContent = text;
  }
}

function el(tag, className, text) {
  const node = document.createElement(tag);
  node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function bar(fraction, color) {
  const track = el("div", "bar");
  const fill = el("div", `fill ${color}`);
  fill.style.width = `${(fraction * 100).toFixed(2)}%`;
  track.append(fill);
  return track;
}

function quotaItem(q) {
  const li = el("li", "quota");
  const row = el("div", "row");
  row.append(el("span", "", q.name), el("span", `percent ${q.color}`, `${q.percent}%`));
  const track = bar(q.percent / 100, q.color);
  if (q.elapsed !== null) {
    const marker = el("div", "marker");
    marker.style.left = `${(q.elapsed * 100).toFixed(2)}%`;
    track.append(marker);
  }
  li.append(row, track);
  if (q.reset_text) li.append(el("div", "reset", q.reset_text));
  return li;
}

function dayItem(d) {
  const li = el("li", d.today ? "day today" : "day");
  li.append(el("span", "", d.name), bar(d.fraction, ""), el("span", "count", d.count));
  return li;
}

function modelItem(m) {
  const li = el("li", "model");
  const share = el("div", "share");
  share.style.width = `${(m.fraction * 100).toFixed(2)}%`;
  li.append(share, el("span", "", m.name), el("span", "count", m.count));
  return li;
}

function render(view) {
  $("plan").textContent = view.plan || "";
  $("plan").title = view.email || "";
  $("error").hidden = !view.error_text;
  $("error").textContent = view.error_text || "";
  $("stale").hidden = !view.stale;
  $("quotas").replaceChildren(...view.quotas.map(quotaItem));
  $("loading").hidden = view.quotas.length > 0 || Boolean(view.error_text);
  $("tokens").hidden = view.days.length === 0;
  $("week-total").textContent = view.week_total ? `${view.week_total} / 7d` : "";
  $("days").replaceChildren(...view.days.map(dayItem));
  $("models").replaceChildren(...view.models.map(modelItem));
  $("no-tokens").hidden = view.models.length > 0;
  $("refresh").disabled = !view.can_refresh;
  $("updated").textContent = view.updated_text || "—";
  $("dot").className = view.updated_text && !view.error_text && !view.stale ? "dot live" : "dot";
  fit();
}

function fit() {
  const height = Math.ceil(document.querySelector("main").getBoundingClientRect().height);
  invoke("fit_popup", { height });
}

async function init() {
  const strings = await invoke("get_strings");
  applyStrings(strings);
  $("refresh").title = strings.popup_refresh;
  render(await invoke("get_state"));
  await listen("state", (event) => render(event.payload));
  $("refresh").addEventListener("click", () => invoke("refresh"));
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") invoke("close_popup");
  });
}

init();
