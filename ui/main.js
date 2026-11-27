const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (s) => document.querySelector(s);
const esc = (s) =>
  String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));

const state = {
  instances: [],
  sel: localStorage.getItem("selected") || null,
  account: null,
  running: new Set(),
};

/* ───── helpers ───── */
let toastTimer;
function toast(msg, isError = false) {
  const t = $("#toast");
  t.textContent = String(msg);
  t.className = "toast" + (isError ? " error" : "");
  t.hidden = false;
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => (t.hidden = true), isError ? 10000 : 3500);
}
const selected = () => state.instances.find((i) => i.id === state.sel) || state.instances[0] || null;
const loaderLabel = (i) => (i.loader === "vanilla" ? "vanilla" : i.loader);
const setStatus = (t) => ($("#status-text").textContent = t);

document.querySelectorAll("[data-close]").forEach((b) => (b.onclick = () => b.closest("dialog").close()));
document.addEventListener("click", (e) => {
  const url = e.target.dataset?.url;
  if (url) { e.preventDefault(); invoke("open_url", { url }).catch((err) => toast(err, true)); }
});

/* ───── instances ───── */
async function loadInstances() {
  state.instances = await invoke("list_instances");
  if (!state.instances.some((i) => i.id === state.sel)) state.sel = state.instances[0]?.id ?? null;
  renderStage();
  renderInstanceList();
}

function renderStage() {
  const inst = selected();
  const busy = inst && state.running.has(inst.id);
  $("#play").disabled = !!busy;
  $("#play-label").textContent = busy ? "running" : "play";
  $("#pick").innerHTML = inst
    ? `<b>${esc(inst.name)}</b> · ${esc(inst.mc_version)} · ${esc(loaderLabel(inst))} ▾`
    : "make your first instance ▾";
}

function renderInstanceList() {
  const ul = $("#inst-list");
  if (!state.instances.length) {
    ul.innerHTML = `<li class="muted">no instances yet :3</li>`;
    return;
  }
  const cur = selected()?.id;
  ul.innerHTML = state.instances
    .map(
      (i) => `<li class="pickable ${i.id === cur ? "sel" : ""}" data-id="${esc(i.id)}">
        <span><b>${esc(i.name)}</b> <span class="muted">${esc(i.mc_version)} · ${esc(loaderLabel(i))}</span></span>
        <button class="ghost del" data-del="${esc(i.id)}">delete</button>
      </li>`
    )
    .join("");
}

$("#pick").onclick = () => $("#dlg-pick").showModal();
$("#inst-list").addEventListener("click", async (e) => {
  const del = e.target.dataset.del;
  if (del) {
    const inst = state.instances.find((i) => i.id === del);
    if (!confirm(`delete "${inst.name}" and all its worlds and mods?`)) return;
    try { await invoke("delete_instance", { id: del }); await loadInstances(); }
    catch (err) { toast(err, true); }
    return;
  }
  const li = e.target.closest("li[data-id]");
  if (!li) return;
  state.sel = li.dataset.id;
  localStorage.setItem("selected", state.sel);
  renderStage();
  $("#dlg-pick").close();
});

/* new instance */
const dlgNew = $("#dlg-new");
async function loadVersions() {
  const list = await invoke("list_versions", { snapshots: $("#n-snap").checked });
  $("#n-version").innerHTML = list.map((v) => `<option>${esc(v.id)}</option>`).join("");
}
async function openNew() {
  $("#dlg-pick").close();
  $("#n-name").value = "";
  dlgNew.showModal();
  try { await loadVersions(); } catch (e) { toast("couldn't load versions: " + e, true); }
}
$("#btn-new").onclick = openNew;
$("#n-snap").onchange = () => loadVersions().catch((e) => toast(e, true));
$("#n-cancel").onclick = () => dlgNew.close();
$("#form-new").addEventListener("submit", async () => {
  try {
    const inst = await invoke("create_instance", {
      name: $("#n-name").value,
      mcVersion: $("#n-version").value,
      loader: $("#n-loader").value,
    });
    state.sel = inst.id;
    localStorage.setItem("selected", inst.id);
    await loadInstances();
    toast("instance created. hit play!");
  } catch (e) { toast(e, true); }
});

/* ───── play ───── */
const nameInput = $("#username");
nameInput.value = localStorage.getItem("username") || "";
nameInput.addEventListener("change", () => localStorage.setItem("username", nameInput.value.trim()));

$("#play").onclick = async () => {
  const inst = selected();
  if (!inst) { toast("make an instance first :3"); return openNew(); }
  if (state.running.has(inst.id)) return;
  if (!state.account && !nameInput.value.trim()) {
    nameInput.focus();
    return toast("type a player name (or sign in with microsoft)", true);
  }
  state.running.add(inst.id);
  renderStage();
  $("#log").textContent = "";
  try {
    await invoke("launch_instance", { id: inst.id, username: nameInput.value });
    setStatus("launched. have fun!");
  } catch (e) {
    state.running.delete(inst.id);
    renderStage();
    setStatus("");
    $("#bar").hidden = true;
    toast(e, true);
  }
};

listen("game-log", (e) => {
  const log = $("#log");
  log.textContent += e.payload + "\n";
  if (log.textContent.length > 200000) log.textContent = log.textContent.slice(-100000);
  log.scrollTop = log.scrollHeight;
});
listen("game-exit", (e) => {
  state.running.delete(e.payload.id);
  renderStage();
  setStatus("");
  if (e.payload.code === 0) toast("game closed. see you soon!");
  else { toast(`game exited with code ${e.payload.code}. open "log" to see why.`, true); }
});

let hideTimer;
listen("progress", (e) => {
  const { stage, done, total } = e.payload;
  setStatus(total > 1 ? `${stage.toLowerCase()} (${done}/${total})` : stage.toLowerCase());
  $("#bar").hidden = total <= 1;
  $("#bar-fill").style.width = (total ? Math.min(100, (done / total) * 100) : 0) + "%";
  clearTimeout(hideTimer);
  if (stage === "Ready") hideTimer = setTimeout(() => { $("#bar").hidden = true; }, 1200);
});

$("#open-log").onclick = () => $("#dlg-log").showModal();

/* ───── mods ───── */
const dlgMods = $("#dlg-mods");
$("#open-mods").onclick = async () => {
  const inst = selected();
  if (!inst) { toast("make an instance first :3"); return openNew(); }
  $("#mods-title").textContent = `mods · ${inst.name}`;
  $("#d-results").innerHTML = "";
  $("#d-note").textContent =
    inst.loader === "vanilla"
      ? "this is a vanilla instance, mods can't be installed. make a fabric instance."
      : `showing mods that work with ${inst.mc_version} on ${inst.loader}.`;
  $("#d-go").disabled = inst.loader === "vanilla";
  dlgMods.showModal();
  await renderMods();
};

document.querySelectorAll(".tab").forEach((t) =>
  t.addEventListener("click", () => {
    document.querySelectorAll(".tab").forEach((x) => x.classList.toggle("active", x === t));
    $("#tab-installed").hidden = t.dataset.tab !== "installed";
    $("#tab-find").hidden = t.dataset.tab !== "find";
  })
);

async function renderMods() {
  const inst = selected();
  try {
    const mods = await invoke("list_mods", { instanceId: inst.id });
    $("#mods").innerHTML = mods.length
      ? mods.map((m) => `<li><span title="${esc(m)}">${esc(m)}</span><button class="ghost del" data-file="${esc(m)}">remove</button></li>`).join("")
      : `<li class="muted">no mods yet. try the "find mods" tab :3</li>`;
  } catch (e) { toast(e, true); }
}
$("#mods").addEventListener("click", async (e) => {
  const file = e.target.dataset.file;
  if (!file) return;
  try { await invoke("remove_mod", { instanceId: selected().id, file }); await renderMods(); }
  catch (err) { toast(err, true); }
});

async function search() {
  const inst = selected();
  if (!inst || inst.loader === "vanilla") return;
  const list = $("#d-results");
  list.innerHTML = `<li class="muted" style="display:block;background:none">searching…</li>`;
  try {
    const hits = await invoke("modrinth_search", { instanceId: inst.id, query: $("#d-query").value });
    list.innerHTML = hits.length
      ? hits.map((h) => `
        <li>
          ${h.icon_url ? `<img src="${esc(h.icon_url)}" alt="" />` : `<div class="noicon"></div>`}
          <div>
            <div class="t">${esc(h.title)} <span class="muted">by ${esc(h.author)}</span></div>
            <div class="d">${esc(h.description)}</div>
            <div class="muted">${h.downloads.toLocaleString()} downloads</div>
          </div>
          <button class="btn" data-pid="${esc(h.project_id)}">install</button>
        </li>`).join("")
      : `<li class="muted" style="display:block;background:none">nothing found. try another search :3</li>`;
  } catch (e) { list.innerHTML = ""; toast(e, true); }
}
$("#d-go").onclick = search;
$("#d-query").addEventListener("keydown", (e) => e.key === "Enter" && search());
$("#d-results").addEventListener("click", async (e) => {
  const pid = e.target.dataset.pid;
  if (!pid) return;
  e.target.disabled = true;
  e.target.textContent = "installing…";
  try {
    const files = await invoke("modrinth_install", { instanceId: selected().id, projectId: pid });
    e.target.textContent = "installed";
    toast(`installed ${files.length} file${files.length === 1 ? "" : "s"} (with required dependencies).`);
    renderMods();
  } catch (err) {
    e.target.disabled = false;
    e.target.textContent = "install";
    toast(err, true);
  }
});

/* ───── microsoft account ───── */
function renderAccount() {
  const a = state.account;
  $("#username").hidden = !!a;
  $("#user-name").hidden = !a;
  $("#cat-avatar").hidden = !!a;
  $("#avatar").hidden = !a;
  $("#auth-btn").textContent = a ? "sign out" : "sign in";
  if (a) {
    $("#user-name").textContent = a.name;
    $("#avatar").src = `https://mc-heads.net/avatar/${encodeURIComponent(a.uuid)}/68`;
    $("#avatar").onerror = () => { $("#avatar").hidden = true; $("#cat-avatar").hidden = false; };
  }
}

const dlgLogin = $("#dlg-login");
$("#auth-btn").onclick = async () => {
  if (state.account) {
    await invoke("ms_logout");
    state.account = null;
    renderAccount();
    return toast("signed out");
  }
  if (!(await invoke("ms_configured"))) return $("#dlg-setup").showModal();
  startLogin();
};

async function startLogin() {
  let dc;
  try { dc = await invoke("ms_start_login"); }
  catch (e) { return toast(e, true); }
  $("#code").textContent = dc.user_code;
  $("#login-state").textContent = "waiting for you to finish in the browser…";
  dlgLogin.dataset.uri = dc.verification_uri;
  dlgLogin.showModal();
  invoke("open_url", { url: dc.verification_uri }).catch(() => {});
  try {
    state.account = await invoke("ms_finish_login", { code: dc });
    renderAccount();
    dlgLogin.close();
    toast(`welcome, ${state.account.name}!`);
  } catch (e) {
    if (String(e).includes("cancelled")) return;
    dlgLogin.close();
    toast(e, true);
  }
}
$("#login-open").onclick = () => invoke("open_url", { url: dlgLogin.dataset.uri }).catch((e) => toast(e, true));
$("#login-copy").onclick = () => navigator.clipboard.writeText($("#code").textContent).then(() => toast("code copied"));
$("#login-cancel").onclick = () => dlgLogin.close();
dlgLogin.addEventListener("close", () => invoke("ms_cancel_login").catch(() => {}));

$("#client-save").onclick = async () => {
  try {
    await invoke("set_client_id", { id: $("#client-id").value });
    $("#dlg-setup").close();
    startLogin();
  } catch (e) { toast(e, true); }
};

/* ───── boot ───── */
(async () => {
  try {
    state.account = await invoke("account_status");
    renderAccount();
    await loadInstances();
  } catch (e) { toast(e, true); }
})();
