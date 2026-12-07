"use strict";

const $ = (s) => document.querySelector(s);
let timer = null;

function show(id) {
  for (const s of document.querySelectorAll("main > section")) s.hidden = s.id !== id;
  const loggedIn = id !== "login";
  $("#nav").hidden = !loggedIn;
  $("#logout").hidden = !loggedIn;
}

const na = (v, f) => (v === null || v === undefined ? "–" : f ? f(v) : String(v));

function fmtUptime(s) {
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  return (d ? d + "d " : "") + h + "h " + m + "m";
}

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
    "link.transport": na(l.transport, (t) => (t === "lan" ? "LAN (no VPN, testing)" : "WireGuard")),
    "audio.state": a.running ? "running" : na(a.error, (e) => "stopped: " + e) ,
    "audio.rate": na(a.sample_rate, (r) => r / 1000 + " kHz"),
    "audio.block": na(a.block_size, (b) => b + " samples (" + (b * 1000 / a.sample_rate).toFixed(2) + " ms)"),
    "audio.io": na(a.inputs, () => a.inputs + " in / " + a.outputs + " out (incl. solo pair)"),
    "audio.load": na(a.load_pct, (p) => p.toFixed(1) + " %"),
    "audio.max": na(a.max_block_us, (u) => u + " µs"),
    "audio.xruns": na(a.xruns),
    "link.state": na(l.state),
    "link.peer": na(l.peer),
    "link.rtt": na(l.rtt_ms, (x) => x.toFixed(1) + " ms"),
    "link.loss": na(l.loss_pct, (x) => x.toFixed(2) + " %"),
    "link.bitrate": na(l.bitrate_kbps, (x) => x.toFixed(0) + " kbps"),
    "link.mode": na(l.bandwidth_mode),
    "control.mode": na(c.mode),
    "control.clients": na(c.clients, (x) => (x.length ? x.join(", ") : "none")),
  };
  for (const el of document.querySelectorAll("[data-k]")) el.textContent = na(v[el.dataset.k]);
  $("#load").value = a.load_pct || 0;
  $("#updated").textContent = "Updated " + new Date().toLocaleTimeString();
}

async function poll() {
  try {
    const r = await fetch("/api/status", { credentials: "same-origin" });
    if (r.status === 401) return stop();
    render(await r.json());
  } catch (e) {
    $("#updated").textContent = "Connection lost. Retrying…";
  }
}

function start() {
  show("status");
  poll();
  clearInterval(timer);
  timer = setInterval(poll, 1000);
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
  await fetch("/api/logout", { method: "POST" });
  stop();
});

if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});

fetch("/api/status").then((r) => (r.ok ? start() : stop())).catch(stop);
