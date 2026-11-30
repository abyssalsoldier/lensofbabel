const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const { getCurrentWindow } = window.__TAURI__.window;

const $ = (id) => document.getElementById(id);
const list = $("list"), msg = $("msg"), applyBtn = $("apply"), bar = $("bar"), barLabel = $("barLabel");
let busy = false;
let langs = [];

function setMsg(text, cls = "muted") {
  msg.textContent = text;
  msg.className = "msg " + cls;
}

// The ticked boxes are the languages that should be installed.
function pending() {
  const add = [], remove = [];
  for (const box of list.querySelectorAll("input")) {
    const l = langs.find((x) => x.tag === box.value);
    if (box.checked && !l.installed) add.push(l.tag);
    if (!box.checked && l.installed) remove.push(l.tag);
  }
  return { add, remove };
}

function plural(n) { return `${n} language${n === 1 ? "" : "s"}`; }

function update() {
  const { add, remove } = pending();
  const parts = [];
  if (add.length) parts.push(`Install ${plural(add.length)}`);
  if (remove.length) parts.push(`${parts.length ? "remove" : "Remove"} ${plural(remove.length)}`);
  applyBtn.textContent = parts.length ? parts.join(", ") : "Apply";
  applyBtn.disabled = busy || !parts.length;
  for (const row of list.children) {
    const box = row.querySelector("input");
    const l = langs.find((x) => x.tag === box.value);
    const note = row.querySelector(".tag");
    if (l.installed && !l.removable) note.textContent = "Installed · Windows fallback";
    else if (l.installed) note.textContent = box.checked ? "Installed" : "Will be removed";
    else note.textContent = box.checked ? "Will be installed" : l.tag;
    row.classList.toggle("removing", l.installed && !box.checked);
  }
}

async function load() {
  const keep = pending();
  langs = await invoke("ocr_languages");
  const installed = langs.filter((l) => l.installed).map((l) => l.name);
  $("installed").textContent = installed.length
    ? `Installed: ${installed.join(", ")}`
    : "No OCR languages are installed yet.";
  list.replaceChildren(...langs.map((l) => {
    const row = document.createElement("label");
    const box = document.createElement("input");
    box.type = "checkbox";
    box.value = l.tag;
    box.checked = (l.installed && !keep.remove.includes(l.tag)) || keep.add.includes(l.tag);
    box.disabled = busy || (l.installed && !l.removable);
    if (l.installed && !l.removable) row.classList.add("fixed");
    const tag = document.createElement("span");
    tag.className = "tag";
    row.append(box, document.createTextNode(l.name), tag);
    return row;
  }));
  update();
}

list.addEventListener("change", update);

listen("ocr:progress", (e) => {
  const { done, total, removing } = e.payload;
  bar.max = total;
  // Indeterminate until the first pack lands: most of the wait is the download.
  if (done > 0) bar.value = done; else bar.removeAttribute("value");
  barLabel.textContent = `${removing ? "Removing" : "Installing"}… ${done} of ${total} done`;
});

applyBtn.addEventListener("click", async () => {
  const { add, remove } = pending();
  if (!add.length && !remove.length) return;
  busy = true;
  for (const box of list.querySelectorAll("input")) box.disabled = true;
  update();
  bar.removeAttribute("value");
  barLabel.textContent = "Waiting for administrator permission…";
  $("progress").hidden = false;
  setMsg("");
  const started = Date.now();
  const timer = setInterval(() => {
    $("elapsed").textContent = `${Math.round((Date.now() - started) / 1000)} s`;
  }, 1000);
  try {
    setMsg(await invoke("change_ocr_languages", { add, remove }), "ok");
  } catch (e) {
    setMsg(String(e), "error");
  }
  clearInterval(timer);
  $("elapsed").textContent = "";
  $("progress").hidden = true;
  busy = false;
  await load();
});

$("close").addEventListener("click", () => getCurrentWindow().hide());

invoke("get_config").then((cfg) => applyTheme(cfg.theme));
listen("config:changed", (e) => applyTheme(e.payload.theme));
// Packs may also be added in Windows Settings while this window is open.
window.addEventListener("focus", () => { if (!busy) load(); });
load();
