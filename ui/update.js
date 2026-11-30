const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const { getCurrentWindow } = window.__TAURI__.window;

const $ = (id) => document.getElementById(id);
let latest = null;

function show(version, current) {
  if (!version) return;
  latest = version;
  $("title").textContent = `Lens of Babel ${version} is available`;
  $("body").textContent = `You have version ${current}. Download the installer and run it to update; your settings are kept.`;
  $("msg").textContent = "";
}

async function load() {
  const [version, current] = await Promise.all([invoke("pending_update"), invoke("app_version")]);
  show(version, current);
}

const close = () => getCurrentWindow().hide();

$("download").addEventListener("click", async () => {
  try {
    await invoke("download_update");
    close();
  } catch (e) {
    $("msg").textContent = String(e);
  }
});

$("later").addEventListener("click", close);

$("skip").addEventListener("click", async () => {
  if (latest) await invoke("skip_update", { version: latest }).catch(() => {});
  close();
});

$("notes").addEventListener("click", (e) => {
  e.preventDefault();
  invoke("open_releases_page").catch((err) => { $("msg").textContent = String(err); });
});

document.addEventListener("keydown", (e) => { if (e.key === "Escape") close(); });

invoke("get_config").then((cfg) => applyTheme(cfg.theme));
listen("config:changed", (e) => applyTheme(e.payload.theme));
listen("update:found", (e) => show(e.payload.latest, e.payload.current));
window.addEventListener("focus", load);
load();
