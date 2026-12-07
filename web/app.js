"use strict";

const $ = (s) => document.querySelector(s);
const $$ = (s) => document.querySelectorAll(s);
let timer = null;
let cfgState = null; // { config, pending_restart, live, confirm, env, path }

// ---------- helpers ----------

const na = (v, f) => (v === null || v === undefined || v === "" ? "–" : f ? f(v) : String(v));

function fmtUptime(s) {
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return (d ? d + "d " : "") + h + "h " + m + "m";
}

async function api(method, url, body, raw) {
  const opt = { method, credentials: "same-origin", headers: {} };
  if (method !== "GET") opt.headers["x-x32rm"] = "1";
  if (body !== undefined) {
    if (raw) opt.body = body;
    else {
      opt.headers["content-type"] = "application/json";
      opt.body = JSON.stringify(body);
    }
  }
  const r = await fetch(url, opt);
  if (r.status === 401) {
    stop();
    throw new Error("login required");
  }
  const ct = r.headers.get("content-type") || "";
  const data = ct.includes("json") ? await r.json() : await r.blob();
  if (!r.ok) throw new Error((data && data.error) || r.statusText);
  return data;
}

function el(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === "class") e.className = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null && v !== false) e.setAttribute(k, v === true ? "" : v);
  }
  for (const k of kids) if (k !== null && k !== undefined) e.append(k);
  return e;
}

function dl(target, rows) {
  target.replaceChildren(...rows.flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, na(v))]));
}

// ---------- navigation ----------

function show(id) {
  for (const s of $$("main > section")) s.hidden = s.id !== id;
  const loggedIn = id !== "login";
  $("#nav").hidden = !loggedIn;
  $("#logout").hidden = !loggedIn;
  for (const a of $$("#nav a")) a.classList.toggle("active", a.getAttribute("href") === "#" + id);
  const act = $("#nav a.active");
  if (act) act.scrollIntoView({ inline: "nearest", block: "nearest" });
  if (id === "scenes") loadScenes();
  if (id === "logs") loadLogs();
  if (["audio", "control", "link", "media", "remote"].includes(id)) loadConfig();
}

function route() {
  const id = (location.hash || "#status").slice(1);
  show($("#" + id) && id !== "login" ? id : "status");
}

window.addEventListener("hashchange", () => {
  if (!$("#nav").hidden) route();
});

// ---------- status ----------

function render(st) {
  const a = st.audio || {}, l = st.link || {}, c = st.control || {};
  const v = {
    role: st.role,
    version: st.version,
    uptime: na(st.uptime_s, fmtUptime),
    cpu_temp: na(st.cpu_temp_c, (t) => t.toFixed(1) + " °C"),
    "audio.backend": a.backend,
    "audio.clock": na(a.clock),
    "audio.usb": na(a.usb_device),
    "audio.state": a.running ? "running" : na(a.error, (e) => "stopped: " + e),
    "audio.rate": na(a.sample_rate, (r) => r / 1000 + " kHz"),
    "audio.block": na(a.block_size, (b) => b + " samples (" + (b * 1000 / a.sample_rate).toFixed(2) + " ms)"),
    "audio.io": na(a.inputs, () => a.inputs + " in / " + a.outputs + " out (incl. solo pair)"),
    "audio.load": na(a.load_pct, (p) => p.toFixed(1) + " %"),
    "audio.max": na(a.max_block_us, (u) => u + " µs"),
    "audio.xruns": na(a.xruns),
    "link.state": na(l.state, (s) => s + (l.peer_name ? " (" + l.peer_name + ")" : "")),
    "link.transport": na(l.transport, (t) => (t === "lan" ? "LAN (no VPN, testing)" : "WireGuard")),
    "link.peer": na(l.peer),
    "link.rtt": na(l.rtt_ms, (x) => x.toFixed(1) + " ms"),
    "link.loss": na(l.loss_pct, (x) => x.toFixed(2) + " %"),
    "link.bitrate": na(l.bitrate_kbps, (x) => x.toFixed(0) + " kbit/s"),
    "link.mode": na(l.bandwidth_mode),
    "link.error": na(l.error),
    "control.mode": na(c.mode),
    "control.clients": na(c.clients, (x) => (x.length ? x.join(", ") : "none")),
  };
  for (const e of $$("[data-k]")) e.textContent = na(v[e.dataset.k]);
  $("#load").value = a.load_pct || 0;
  const m = st.media;
  if (m && m.sent_kbps !== undefined) {
    dl($("#media-dl"), [
      ["Selection", m.selection], ["Mode", m.mode], ["Remote", m.peer],
      ["Sent", m.sent_kbps.toFixed(0) + " kbit/s"], ["Received", m.received_kbps.toFixed(0) + " kbit/s"],
      ["Loss", m.loss_pct.toFixed(2) + " %"], ["Jitter", m.jitter_ms.toFixed(1) + " ms"],
      ["Upload est.", m.capacity_kbps ? m.capacity_kbps + " kbit/s" : null], ["Probing", m.probing ? "yes" : "no"],
      ["Streams", m.streams], ["Solo", m.solo.length ? m.solo.join(", ") : "none"],
    ]);
    $("#media-log").textContent = (m.log || []).slice().reverse().join("\n");
  } else if (m) {
    dl($("#media-dl"), [
      ["Mode", m.mode], ["Card", m.card_device || "none (control only)"], ["Packets", m.packets],
      ["Lost", m.lost], ["Late", m.late], ["Concealed", m.concealed], ["Underruns", m.underruns],
      ["Jitter", m.jitter_ms.toFixed(1) + " ms"], ["Audio streams", m.audio_streams], ["Meters", m.meters ? "yes" : "no"],
    ]);
  } else dl($("#media-dl"), [["State", "off"]]);
  const x = st.x32;
  $("#x32-card").hidden = !x;
  if (x) {
    dl($("#x32-dl"), [
      ["Address", x.address], ["State", x.up ? "connected" : "no reply"], ["Info", x.info],
      ["Full reads", x.full_reads], ["To site", x.to_site], ["From site", x.from_site],
      ["OSC rx / tx", x.rx + " / " + x.tx],
    ]);
  }
  $("#updated").textContent = "Updated " + new Date().toLocaleTimeString();
}

async function poll() {
  if ($("#status").hidden) return;
  try {
    render(await api("GET", "/api/status"));
  } catch (e) {
    $("#updated").textContent = "Connection lost. Retrying…";
  }
}

// ---------- config pages ----------

const ENUMS = {
  role: ["site", "remote"],
  "audio.backend": ["sim", "dante", "usb", "dante_usb"],
  "audio.clock": ["dante", "usb"],
  "audio.io_profile": ["40x16", "32x8", "32x2"],
  "audio.sample_rate": [44100, 48000, 96000],
  "audio.sim.source": ["tones", "pink", "silence", "file"],
  "control.mode": ["x32", "sq", "off"],
  "link.transport": ["wireguard", "lan"],
  "media.bandwidth": ["auto", "high", "medium", "low"],
  "media.card_rate": [44100, 48000],
};

const HELP = {
  "audio.block_size": "0 = 64 at 44.1/48 kHz, 128 at 96 kHz",
  "audio.input_patch": "One per line: dante:N, usb:N or off. Empty = default",
  "audio.output_patch": "One per line, + joins ports: dante:3+usb:3. Empty = default",
  "audio.rt.core": "Empty = no CPU pin",
  "link.psk": "16+ characters, same on both sides. Leave ******** to keep",
  "link.bind": "Site: WireGuard or LAN address",
  "link.peer": "Remote: the site, IP:port",
  "link.x32": "Remote: the real X32, IP:10023",
  "link.exclude": "One pattern per line. Empty = built-in list",
  "web.password": "8+ characters. Leave ******** to keep",
  "web.bind": "One IP:port per line. LAN/VPN addresses only",
  "media.card_device": "Remote: X-USB ALSA device. Empty = control only",
  "media.program_channels": "Two card channels (1-based), e.g. 31, 32. Empty = off",
  "control.sq.bind": "SQ MIDI protocol, TCP (SQ port 51325)",
  "control.sq.midi_channel": "1..16, same as the SQ MIDI app",
};

const get = (o, path) => path.split(".").reduce((x, k) => (x == null ? undefined : x[k]), o);
function put(o, path, v) {
  const ks = path.split(".");
  let x = o;
  for (const k of ks.slice(0, -1)) x = x[k] ??= {};
  x[ks.at(-1)] = v;
}

function field(path, value) {
  const id = "f-" + path.replace(/\./g, "-");
  const label = path.split(".").at(-1).replace(/_/g, " ");
  const opts = ENUMS[path];
  let input;
  const kind = Array.isArray(value) ? "array" : value === null ? "null" : typeof value;
  if (opts) {
    input = el("select", { id }, ...opts.map((o) => el("option", { value: o, selected: String(o) === String(value) }, String(o))));
    input.dataset.type = typeof opts[0];
  } else if (kind === "boolean") {
    input = el("input", { id, type: "checkbox", checked: value });
  } else if (kind === "number") {
    input = el("input", { id, type: "number", step: "any", value });
  } else if (kind === "array") {
    const nums = value.length && typeof value[0] === "number";
    const isNumList = nums || /channels|cores/.test(path);
    input = el("textarea", { id, rows: isNumList ? 1 : Math.max(2, Math.min(8, value.length + 1)) }, isNumList ? value.join(", ") : value.join("\n"));
    input.dataset.type = isNumList ? "numlist" : "strlist";
  } else {
    const secret = path === "link.psk" || path === "web.password";
    input = el("input", { id, type: secret ? "password" : "text", value: value ?? "", autocomplete: "off" });
    if (kind === "null") input.dataset.type = "nullable";
  }
  input.dataset.path = path;
  if (kind !== "null" && !input.dataset.type) input.dataset.type = kind;
  const env = cfgState && cfgState.env && cfgState.env[path];
  const help = HELP[path] || "";
  const live = cfgState && cfgState.live.includes(path) ? " (applies at once)" : "";
  return el("label", { class: kind === "boolean" ? "check" : "" }, el("span", {}, label),
    input, help || env || live ? el("small", { class: "muted" }, help + live + (env ? " Set by the environment: the file value is not used." : "")) : null);
}

function fields(obj, prefix) {
  const out = [];
  for (const [k, v] of Object.entries(obj)) {
    const p = prefix ? prefix + "." + k : k;
    if (v && typeof v === "object" && !Array.isArray(v)) {
      out.push(el("fieldset", {}, el("legend", {}, p), ...fields(v, p)));
    } else out.push(field(p, v));
  }
  return out;
}

function readField(inp) {
  const t = inp.dataset.type;
  if (inp.type === "checkbox") return inp.checked;
  const v = inp.value.trim();
  if (t === "number") return v === "" ? 0 : Number(v);
  if (t === "numlist") return v === "" ? [] : v.split(/[\s,]+/).filter(Boolean).map(Number);
  if (t === "strlist") return v === "" ? [] : v.split("\n").map((s) => s.trim()).filter(Boolean);
  if (t === "nullable") return v === "" ? null : isNaN(Number(v)) ? v : Number(v);
  return v;
}

function buildForms() {
  const c = cfgState.config;
  for (const f of $$("form.cfg")) {
    const parts = [];
    if (f.dataset.sections) {
      const scalars = [];
      for (const s of f.dataset.sections.split(" ")) {
        const v = c[s];
        if (v && typeof v === "object" && !Array.isArray(v)) parts.push(el("fieldset", {}, el("legend", {}, s), ...fields(v, s)));
        else scalars.push(field(s, v));
      }
      if (scalars.length) parts.unshift(el("fieldset", {}, el("legend", {}, "general"), ...scalars));
    } else {
      parts.push(el("fieldset", {}, ...f.dataset.keys.split(" ").map((k) => field(k, get(c, k)))));
    }
    const msg = el("p", { class: "msg", role: "status" });
    f.replaceChildren(el("div", { class: "card" }, ...parts,
      el("div", { class: "row" }, el("button", { type: "submit" }, "Save"), el("span", { class: "muted" }, "File: " + cfgState.path)), msg));
    f.onsubmit = (e) => save(e, f, msg);
  }
}

async function save(e, form, msg) {
  e.preventDefault();
  const next = structuredClone(cfgState.config);
  for (const inp of form.querySelectorAll("[data-path]")) put(next, inp.dataset.path, readField(inp));
  const changed = cfgState.confirm.filter((k) => JSON.stringify(get(next, k)) !== JSON.stringify(get(cfgState.config, k)));
  if (changed.length && !confirm("Changing " + changed.join(", ") + " restarts the service and stops audio. Save?")) return;
  msg.className = "msg";
  msg.textContent = "Saving…";
  try {
    const r = await api("PUT", "/api/config", next);
    msg.textContent = "Saved." + (r.applied.length ? " Applied now: " + r.applied.join(", ") + "." : "") +
      (r.restart.length ? " At restart: " + r.restart.join(", ") + "." : "");
    await loadConfig(true);
  } catch (err) {
    msg.className = "msg error";
    msg.textContent = err.message;
  }
}

async function loadConfig(keepForms) {
  try {
    cfgState = await api("GET", "/api/config");
  } catch (e) {
    return;
  }
  if (!keepForms) buildForms();
  const p = cfgState.pending_restart;
  $("#banner").hidden = !p.length;
  $("#banner-text").textContent = "Saved changes wait for a restart: " + p.join(", ");
}

$("#restart").addEventListener("click", async () => {
  if (!confirm("Restart x32rm now? Audio stops for a few seconds.")) return;
  try {
    await api("POST", "/api/restart");
    $("#banner-text").textContent = "Restarting… (needs systemd; this page reconnects)";
    setTimeout(() => location.reload(), 5000);
  } catch (e) {
    $("#banner-text").textContent = e.message;
  }
});

// ---------- scenes ----------

let uploadSlot = 0;

async function loadScenes() {
  const err = $("#scene-error");
  err.textContent = "";
  let list;
  try {
    list = await api("GET", "/api/scenes");
  } catch (e) {
    err.textContent = e.message === "not available" ? "Scenes are on the site role only." : e.message;
    return;
  }
  const cmd = (n, c, body) => async () => {
    if (c === "delete" && !confirm("Delete scene " + n + "?")) return;
    const b = body ? body() : undefined;
    if (body && b === undefined) return;
    try {
      await api("POST", `/api/scenes/${n}/${c}`, b);
      loadScenes();
    } catch (e) {
      err.textContent = e.message;
    }
  };
  $("#scene-rows").replaceChildren(...list.map((s) => el("tr", { class: s.used ? "" : "empty" },
    el("td", {}, String(s.n).padStart(2, "0")), el("td", {}, s.name || (s.used ? "(no name)" : "")), el("td", { class: "muted" }, s.note),
    el("td", { class: "actions" },
      s.used ? el("button", { onclick: cmd(s.n, "load") }, "Load") : null,
      el("button", { class: "secondary", onclick: cmd(s.n, "save", () => {
        const name = prompt("Scene name", s.name || "");
        return name === null ? undefined : { name, note: s.note || "" };
      }) }, "Save"),
      s.used ? el("a", { class: "button secondary", href: `/api/scenes/${s.n}/file`, download: `scene${String(s.n).padStart(3, "0")}.scn` }, "Download") : null,
      el("button", { class: "secondary", onclick: () => { uploadSlot = s.n; $("#scene-file").click(); } }, "Upload"),
      s.used ? el("button", { class: "danger", onclick: cmd(s.n, "delete") }, "Delete") : null))));
}

$("#scene-file").addEventListener("change", async (e) => {
  const f = e.target.files[0];
  e.target.value = "";
  if (!f) return;
  try {
    await api("PUT", `/api/scenes/${uploadSlot}/file`, await f.arrayBuffer(), true);
    loadScenes();
  } catch (err) {
    $("#scene-error").textContent = err.message;
  }
});

// ---------- logs ----------

async function loadLogs() {
  if ($("#logs").hidden) return;
  try {
    const r = await api("GET", "/api/logs");
    const pre = $("#log-lines");
    const atEnd = pre.scrollTop + pre.clientHeight >= pre.scrollHeight - 20;
    pre.textContent = r.lines.join("\n");
    if (atEnd) pre.scrollTop = pre.scrollHeight;
  } catch (e) {}
}

// ---------- login ----------

function start() {
  route();
  loadConfig();
  poll();
  clearInterval(timer);
  timer = setInterval(() => {
    poll();
    loadLogs();
  }, 1000);
}

function stop() {
  clearInterval(timer);
  show("login");
  $("#password").focus();
}

$("#login-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  $("#login-error").textContent = "";
  const r = await fetch("/api/login", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ password: $("#password").value }),
  });
  $("#password").value = "";
  if (r.ok) start();
  else $("#login-error").textContent = (await r.json().catch(() => ({}))).error || "Login failed";
});

$("#logout").addEventListener("click", async () => {
  await fetch("/api/logout", { method: "POST", headers: { "x-x32rm": "1" } });
  stop();
});

if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});

fetch("/api/status").then((r) => (r.ok ? start() : stop())).catch(stop);
