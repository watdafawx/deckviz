// DeckViz companion plugin (raw Stream Deck WebSocket protocol, no dependencies).
// - GET http://127.0.0.1:39517/show  -> switch XL decks to the bundled blank "Visualizer" profile
// - GET http://127.0.0.1:39517/hide  -> switch back to the previous profile
// - GET http://127.0.0.1:39517/state -> {"active": bool}
// - GET http://127.0.0.1:39517/live?k=3,4 -> keys (row * 8 + column) that are scene buttons: their key-up
//   does not switch back
// Any key press on the blank profile also switches back.
"use strict";
const http = require("node:http");
const fs = require("node:fs");
const path = require("node:path");
const WebSocket = globalThis.WebSocket ?? require("ws");

const PORT = 39517;
const ACTION = "com.deckviz.visualizer.blank";
const PROFILE = "profiles/Visualizer";
const XL_TYPE = 2;
const LOG = path.join(__dirname, "plugin.log");

// Logs keep today and the previous day: a log last written on an earlier day (or past 5 MB)
// becomes <name>.prev.log. deckviz.exe rotates its own log while it runs.
function rotate(file) {
  try {
    const st = fs.statSync(file);
    if (st.mtime.toDateString() !== new Date().toDateString() || st.size > 5 * 1024 * 1024)
      fs.renameSync(file, file.replace(/\.log$/, ".prev.log"));
  } catch {}
}

let logDay = "";
function log(...a) {
  const day = new Date().toDateString();
  if (day !== logDay) { rotate(LOG); logDay = day; }
  try { fs.appendFileSync(LOG, `${new Date().toISOString()} ${a.join(" ")}\n`); } catch {}
}

const arg = (name) => process.argv[process.argv.indexOf(name) + 1];
const port = arg("-port"), pluginUUID = arg("-pluginUUID"), registerEvent = arg("-registerEvent");
let info = {};
try { info = JSON.parse(arg("-info")); } catch {}

const devices = new Map(); // device id -> type
for (const d of info.devices || []) devices.set(d.id, d.type);
const shownOn = new Set(); // devices currently switched to our profile
let liveKeys = new Set(); // scene buttons drawn by deckviz.exe

const ws = new WebSocket(`ws://127.0.0.1:${port}`);
const send = (o) => ws.send(JSON.stringify(o));

ws.onopen = () => { send({ event: registerEvent, uuid: pluginUUID }); log("registered"); };
ws.onerror = (e) => log("socket error", e?.message ?? e);
process.on("uncaughtException", (e) => log("uncaught", e.stack));
log("starting; port", port, "node", process.version, "ws impl", globalThis.WebSocket ? "global" : "ws pkg");
ws.onclose = () => { log("socket closed, exiting"); process.exit(0); };
ws.onmessage = (e) => {
  const m = JSON.parse(e.data);
  switch (m.event) {
    case "deviceDidConnect": devices.set(m.device, m.deviceInfo?.type); break;
    case "deviceDidDisconnect": devices.delete(m.device); shownOn.delete(m.device); break;
    // Switch back on key UP so the whole press is consumed by the blank key and never reaches the real profile.
    case "keyUp": {
      if (m.action !== ACTION) break;
      const c = m.payload?.coordinates;
      if (c && liveKeys.has(c.row * 8 + c.column)) break; // a scene button: deckviz handles it
      log("keyUp on blank key -> hide"); hide(); break;
    }
  }
};

function show() {
  for (const [id, type] of devices) {
    if (type !== XL_TYPE || shownOn.has(id)) continue;
    send({ event: "switchToProfile", context: pluginUUID, device: id, payload: { profile: PROFILE } });
    shownOn.add(id);
    log("show on", id);
  }
}

function hide() {
  for (const id of shownOn) {
    send({ event: "switchToProfile", context: pluginUUID, device: id, payload: {} }); // no profile = previous
    log("hide on", id);
  }
  shownOn.clear();
}

// ---- launch the visualizer app (bin/deckviz.exe) with settings from config.json; relaunch if it dies
const { spawn, execFileSync } = require("node:child_process");
const EXE = path.join(__dirname, "bin", "deckviz.exe");
let child = null, stopping = false;

function launchApp() {
  if (stopping || !fs.existsSync(EXE)) return;
  // Settings live in %APPDATA%\deckviz\settings.json and are edited from the app's tray icon.
  // append, so a crash log survives the relaunch
  const appLog = path.join(__dirname, "deckviz.log");
  rotate(appLog);
  const out = fs.openSync(appLog, "a");
  child = spawn(EXE, [], { stdio: ["ignore", out, out], windowsHide: true });
  fs.closeSync(out); // the child has its own handle
  log("launched deckviz.exe pid", child.pid);
  child.on("exit", (code) => {
    log("deckviz.exe exited", code);
    child = null;
    // Exit code 0 = user chose Quit in the tray (or plugin went away): stay closed until next Elgato start.
    if (!stopping && code !== 0) setTimeout(launchApp, 5000);
  });
}

function stopApp() {
  stopping = true;
  if (child) try { child.kill(); } catch {}
}
process.on("exit", stopApp);
process.on("SIGTERM", () => { stopApp(); process.exit(0); });

try { execFileSync("taskkill", ["/IM", "deckviz.exe", "/F"], { stdio: "ignore" }); } catch {} // stale copies

http.createServer((req, res) => {
  const [url, query = ""] = req.url.split("?");
  if (url === "/live") {
    const k = new URLSearchParams(query).get("k") || "";
    liveKeys = new Set(k.split(",").filter(Boolean).map(Number));
  }
  else if (url === "/show") show();
  else if (url === "/hide") hide();
  else if (url !== "/state") { res.writeHead(404).end(); return; }
  res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({ active: shownOn.size > 0 }));
}).listen(PORT, "127.0.0.1", () => { log("http listening on", PORT); launchApp(); })
  .on("error", (err) => log("http error", err.message));
