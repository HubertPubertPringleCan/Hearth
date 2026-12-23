// Hearth web app: chat, pictures and files, calls, and watching screen shares, from any
// browser or phone. It talks to the host that served this page.
"use strict";

const VERSION = 2;
const K_JSON = 0, K_AUDIO = 2, K_JPEG = 4;
const CODEC_PCM16K = 2, FLAG_STREAM = 0x80;
const COLORS = ["#e07a3f", "#4f9dde", "#5cb87a", "#c46fc9", "#d9b23d", "#4db6b0", "#d65c6c", "#8a86e0"];

const $ = (sel, root = document) => root.querySelector(sel);
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
const store = {
  get: (k, d) => { try { const v = localStorage.getItem("hearth." + k); return v === null ? d : JSON.parse(v); } catch { return d; } },
  set: (k, v) => localStorage.setItem("hearth." + k, JSON.stringify(v)),
};

const S = {
  ws: null, me: 0, settings: {}, channels: [], members: new Map(), messages: new Map(), token: "",
  admin: false, view: { kind: "text", id: 0 }, unread: new Map(), watching: 0, call: null,
  muted: false, deafened: false, lastHeard: new Map(), uploads: [], uploadShown: 0,
  frameUrl: null, status: "", streamFps: 0, frames: [], emojis: [],
};

// ---------------------------------------------------------------- account

function newAccountNumber() {
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  return Array.from(b, (x) => String(x % 10)).join("");
}
const fmtNumber = (n) => n.replace(/(\d{4})(?=\d)/g, "$1 ");
const account = () => store.get("account", "");
const profile = () => store.get("profile", { name: "", avatar: null, status: "", color: null });
function guessDevice() {
  const ua = navigator.userAgent;
  if (/iPhone/.test(ua)) return "iPhone";
  if (/iPad/.test(ua)) return "iPad";
  if (/Android/.test(ua)) return "Android phone";
  return "Web browser";
}

function signInScreen() {
  const acc = account();
  $("#app").innerHTML = `
  <div class="center"><div class="card">
    <img class="logo" src="/icon.svg" alt="">
    <h1>Hearth</h1>
    <p class="muted">Your account is just a number: no email, no password. Keep it safe; use it on every device.</p>
    <div id="acc"></div>
    <label>YOUR NAME</label><input id="name" maxlength="32" value="${esc(profile().name)}">
    <label>THIS DEVICE'S NAME</label><input id="device" maxlength="40" value="${esc(store.get("device", guessDevice()))}">
    <label>SERVER PASSWORD (IF THERE IS ONE)</label><input id="pw" type="password" value="${esc(store.get("pw:" + location.host, ""))}">
    <div style="margin-top:14px" class="row"><button class="accent" id="go">Join ${esc(location.hostname)}</button></div>
    <p id="err" class="small" style="color:var(--live)"></p>
  </div></div>`;
  const accBox = $("#acc");
  const drawAcc = () => {
    const a = account();
    if (a) {
      accBox.innerHTML = `<label>ACCOUNT NUMBER</label><div class="number" id="num">${"•••• ".repeat(3)}${a.slice(-4)}</div>
        <div class="row"><button id="show">Show</button><button id="other">Use another number</button></div>`;
      $("#show").onclick = () => ($("#num").textContent = fmtNumber(a));
      $("#other").onclick = () => { store.set("account", ""); drawAcc(); };
    } else {
      accBox.innerHTML = `<div class="row"><button class="accent" id="create">Create account number</button></div>
        <label>OR ENTER YOUR NUMBER</label><input id="numin" inputmode="numeric" placeholder="1234 5678 9012 3456">`;
      $("#create").onclick = () => { store.set("account", newAccountNumber()); drawAcc(); };
      $("#numin").onchange = (e) => { const n = e.target.value.replace(/\D/g, ""); if (n.length >= 8) { store.set("account", n); drawAcc(); } };
    }
  };
  drawAcc();
  if (!acc) $("#create")?.focus();
  $("#go").onclick = () => {
    const name = $("#name").value.trim();
    if (!name) return ($("#err").textContent = "Pick a name first.");
    const n = $("#numin")?.value.replace(/\D/g, "");
    if (n && n.length >= 8) store.set("account", n);
    if (!account()) store.set("account", newAccountNumber());
    store.set("profile", { ...profile(), name });
    store.set("device", $("#device").value.trim() || guessDevice());
    store.set("pw:" + location.host, $("#pw").value);
    unlockAudio();
    connect();
  };
}

// ---------------------------------------------------------------- connection

function connect() {
  S.status = "Connecting…";
  $("#app").innerHTML = `<div class="center"><div class="card"><h1>Connecting…</h1><p class="muted">${esc(location.host)}</p></div></div>`;
  const ws = new WebSocket((location.protocol === "https:" ? "wss://" : "ws://") + location.host + "/ws");
  ws.binaryType = "arraybuffer";
  S.ws = ws;
  ws.onopen = () => send({ type: "Hello", profile: profile(), password: store.get("pw:" + location.host, ""), version: VERSION, account: account(), device: store.get("device", guessDevice()) });
  ws.onmessage = (e) => (typeof e.data === "string" ? onJson(JSON.parse(e.data)) : onBinary(new Uint8Array(e.data)));
  ws.onclose = () => {
    if (S.ws !== ws) return;
    stopMic();
    $("#app").innerHTML = `<div class="center"><div class="card"><h1>Connection paused</h1>
      <p>${esc(S.rejected || "We couldn't stay connected to the host. Check your connection and that the host is running, then try again.")}</p>
      <div class="row"><button class="accent" id="retry">Retry</button><button id="cancel">Cancel</button></div></div></div>`;
    $("#retry").onclick = connect;
    $("#cancel").onclick = () => { S.rejected = ""; signInScreen(); };
  };
}
const send = (m) => S.ws && S.ws.readyState === 1 && S.ws.send(JSON.stringify(m));
function sendBinary(kind, bytes) {
  if (!S.ws || S.ws.readyState !== 1) return;
  const b = new Uint8Array(bytes.length + 1);
  b[0] = kind; b.set(bytes, 1);
  S.ws.send(b);
}
setInterval(() => send({ type: "Ping", t: Date.now() }), 5000);

function onJson(m) {
  switch (m.type) {
    case "Welcome":
      S.me = m.you; S.settings = m.settings; S.channels = m.channels; S.admin = m.is_admin; S.token = m.token; S.emojis = m.emojis || [];
      S.members = new Map(m.members.map((x) => [x.id, x]));
      S.messages = new Map();
      for (const msg of m.history) pushMsg(msg, false);
      S.view = { kind: "text", id: firstText() };
      document.title = m.settings.name + " · Hearth";
      layout();
      applyLook();
      break;
    case "Emojis": S.emojis = m.emojis; break;
    case "Rejected": S.rejected = "The host said no: " + m.reason; break;
    case "MemberJoined": case "MemberUpdated":
      S.members.set(m.member.id, m.member);
      if (m.member.id === S.me) S.call = m.member.call;
      if (S.watching && !S.members.get(S.watching)?.stream) stopWatching();
      renderSide(); renderMembers(); if (S.view.kind === "call") renderMain();
      break;
    case "MemberLeft":
      S.members.delete(m.id);
      if (S.watching === m.id) stopWatching();
      renderSide(); renderMembers(); if (S.view.kind === "call") renderMain();
      break;
    case "Message": pushMsg(m.msg, true); break;
    case "Channels":
      S.channels = m.channels;
      if (!S.channels.find((c) => c.id === S.view.id)) S.view = { kind: "text", id: firstText() };
      renderSide(); renderMain();
      break;
    case "Settings": S.settings = m.settings; renderSide(); applyLook(); break;
    case "Pong": S.ping = Date.now() - m.t; break;
    case "Notice": toast(m.text); break;
  }
}
const firstText = () => (S.channels.find((c) => c.kind !== "Voice") || S.channels[0] || { id: 0 }).id;

function onBinary(b) {
  const kind = b[0];
  const dv = new DataView(b.buffer, b.byteOffset);
  if (kind === K_JPEG && b.length > 5) {
    const user = dv.getUint32(1);
    if (user !== S.watching) return;
    const url = URL.createObjectURL(new Blob([b.subarray(5)], { type: "image/jpeg" }));
    const img = $("#streamimg");
    if (img) img.src = url;
    if (S.frameUrl) URL.revokeObjectURL(S.frameUrl);
    S.frameUrl = url;
    const now = performance.now();
    S.frames.push(now);
    while (S.frames.length && now - S.frames[0] > 1000) S.frames.shift();
  } else if (kind === K_AUDIO && b.length > 6) {
    const user = dv.getUint32(1);
    const codec = b[5];
    if ((codec & 0x7f) !== CODEC_PCM16K) return;
    const isStream = (codec & FLAG_STREAM) !== 0;
    if (!isStream) markHeard(user);
    playPcm(user, isStream, b.subarray(6));
  }
}

// ---------------------------------------------------------------- messages

function pushMsg(msg, live) {
  if (!S.messages.has(msg.channel)) S.messages.set(msg.channel, []);
  S.messages.get(msg.channel).push(msg);
  if (!live) return;
  const here = S.view.id === msg.channel && document.visibilityState === "visible";
  if (S.view.id === msg.channel) appendMessages();
  if (!here) {
    S.unread.set(msg.channel, (S.unread.get(msg.channel) || 0) + 1);
    renderSide();
  }
  if (msg.author !== S.me) notify(msg);
}

function notify(msg) {
  const mode = store.get("notify", "all");
  const me = profile().name.toLowerCase();
  const mention = me && msg.text.toLowerCase().includes("@" + me);
  if (mode === "off" || (mode === "mentions" && !mention)) return;
  if (document.visibilityState === "visible" && S.view.id === msg.channel) return;
  if (store.get("notifySound", true)) beep();
  if ("Notification" in window && Notification.permission === "granted") {
    try { new Notification(msg.author_name, { body: msg.text || (msg.attachment ? "sent " + msg.attachment.name : ""), icon: "/icon.svg" }); } catch {}
  }
}

/// The first letters of a name's words; emojis only count when there's nothing else.
function initials(name) {
  const words = name.split(/\s+/).filter(Boolean), letters = words.filter((w) => /^[\p{L}\p{N}]/u.test(w));
  return (letters.length ? letters : words.slice(0, 1)).slice(0, 2).map((w) => [...w][0]).join("").toUpperCase();
}

function avatarHtml(p, size, talking = false) {
  const name = p?.name || "?";
  const color = p?.color ? `rgb(${p.color.join(",")})` : COLORS[[...name].reduce((a, c) => (a * 31 + c.charCodeAt(0)) >>> 0, 7) % COLORS.length];
  const img = p?.avatar ? `background-image:url(data:image/png;base64,${p.avatar});` : `background-color:${color};`;
  const ini = p?.avatar ? "" : esc(initials(name));
  return `<span class="av${talking ? " talking" : ""}" style="width:${size}px;height:${size}px;font-size:${size * 0.38}px;${img}">${ini}</span>`;
}
const nameColor = (p) => (p?.color ? `rgb(${p.color.join(",")})` : COLORS[[...(p?.name || "?")].reduce((a, c) => (a * 31 + c.charCodeAt(0)) >>> 0, 7) % COLORS.length]);
const fmtSize = (n) => (n >= 1 << 30 ? (n / (1 << 30)).toFixed(1) + " GB" : n >= 1 << 20 ? (n / (1 << 20)).toFixed(1) + " MB" : n >= 1024 ? Math.round(n / 1024) + " KB" : n + " bytes");
const fileUrl = (a) => `/files/${a.file_id}?t=${encodeURIComponent(S.token)}&name=${encodeURIComponent(a.name)}`;

// ---------------------------------------------------------------- custom emojis and stickers
const isPicture = (id) => /^[0-9a-f]{64}$/.test(id || "");
const pictureUrl = (id) => `/pictures/${id}?t=${encodeURIComponent(S.token)}`;
const emojiImg = (e, cls) => `<img class="${cls}" src="${pictureUrl(e.id)}" alt=":${esc(e.name)}:" title=":${esc(e.name)}:">`;

/// The text with the custom emojis it names as pictures.
function textHtml(m) {
  const known = new Map((m.emojis || []).filter((e) => isPicture(e.id)).map((e) => [e.name, e]));
  let named = false, other = false;
  const html = m.text.split(/(:[A-Za-z0-9_-]+:)/).map((part) => {
    const e = part.length > 2 && part.startsWith(":") && part.endsWith(":") && known.get(part.slice(1, -1));
    if (e) { named = true; return emojiImg(e, "emoji"); }
    if (part.trim()) other = true;
    return esc(part);
  }).join("");
  return `<div class="text${named && !other ? " big" : ""}">${html}</div>`;
}

/// The server's custom emojis that a text names.
function emojisIn(text) {
  const names = new Set((text.match(/:[A-Za-z0-9_-]+:/g) || []).map((n) => n.slice(1, -1)));
  return S.emojis.filter((e) => !e.sticker && names.has(e.name)).map(({ name, id }) => ({ name, id }));
}

function emojiPicker(ta) {
  const old = $("#picker");
  if (old) { old.remove(); return; }
  const list = (sticker) => S.emojis.map((e, i) => (!!e.sticker === sticker && isPicture(e.id) ? `<button class="icon" data-i="${i}">${emojiImg(e, sticker ? "sticker" : "emoji")}</button>` : "")).join("");
  const emojis = list(false), stickers = list(true);
  $(".composer").insertAdjacentHTML("afterbegin", `<div id="picker">${emojis ? `<div class="section">EMOJIS</div>${emojis}` : ""}${stickers ? `<div class="section">STICKERS</div>${stickers}` : ""}
    ${emojis || stickers ? "" : `<p class="muted small">This server has no emojis or stickers of its own yet. They're made in the Hearth app.</p>`}</div>`);
  $("#picker").onclick = (ev) => {
    const e = S.emojis[ev.target.closest("[data-i]")?.dataset.i];
    if (!e) return;
    if (e.sticker) send({ type: "Send", channel: S.view.id, text: `:${e.name}:`, emojis: [], sticker: { name: e.name, id: e.id } });
    else { ta.setRangeText(`:${e.name}: `, ta.selectionStart, ta.selectionEnd, "end"); ta.focus(); }
    $("#picker").remove();
  };
}

// ---------------------------------------------------------------- the server's look (see ui/theme.rs)
const WHITE = [255, 255, 255], BLACK = [0, 0, 0];
const mix = (a, b, k) => a.map((v, i) => Math.round(v + (b[i] - v) * k));
const light = (c) => { const [r, g, b] = c.map((v) => (v /= 255) <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
const contrast = (a, b) => { const [x, y] = [light(a), light(b)]; return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05); };
const towards = (c, on, least, to) => { for (let k = 0; k <= 1; k += 0.05) { const m = mix(c, to, k); if (contrast(m, on) >= least) return m; } return to; };

function applyLook() {
  const look = S.settings.look || {}, v = {};
  let dark = true, main = [0x24, 0x26, 0x2b];
  if (look.base) {
    const b = (main = look.base);
    dark = contrast(WHITE, b) >= contrast(BLACK, b);
    const best = dark ? WHITE : BLACK, away = dark ? BLACK : WHITE;
    if (contrast(best, b) < (dark ? 9 : 11)) {
      Object.assign(v, { rail: mix(b, away, 0.42), side: mix(b, away, 0.22), card: mix(b, away, 0.12), input: mix(b, away, 0.28), hover: mix(b, away, 0.38), text: best, muted: mix(best, b, 0.12) });
    } else if (dark) {
      Object.assign(v, { rail: mix(b, BLACK, 0.42), side: mix(b, BLACK, 0.22), card: mix(b, WHITE, 0.045), input: mix(b, WHITE, 0.08), hover: mix(b, WHITE, 0.12) });
      v.text = towards([0xea, 0xe7, 0xe2], v.hover, 7, WHITE);
      v.muted = towards(mix(v.text, b, 0.4), v.input, 4.5, WHITE);
    } else {
      Object.assign(v, { rail: mix(b, BLACK, 0.14), side: mix(b, BLACK, 0.06), card: mix(b, WHITE, 0.45), input: mix(b, BLACK, 0.055), hover: mix(b, BLACK, 0.1) });
      v.text = towards([0x20, 0x21, 0x26], v.rail, 7, BLACK);
      v.muted = towards(mix(v.text, b, 0.4), v.side, 4.5, BLACK);
    }
    v.main = b;
  }
  if (look.accent || look.base) {
    const a = look.accent || [0xf0, 0x8a, 0x3c];
    v.accent = look.base ? towards(a, main, 2.4, dark ? WHITE : BLACK) : a;
    v["accent-dark"] = mix(main, a, dark ? 0.32 : 0.28);
    v["on-accent"] = contrast(WHITE, v.accent) >= 2.2 ? WHITE : [0x1a, 0x1a, 0x1e];
  }
  const css = document.documentElement.style;
  for (const k of ["rail", "side", "main", "card", "input", "hover", "text", "muted", "accent", "accent-dark", "on-accent"]) v[k] ? css.setProperty("--" + k, `rgb(${v[k].join(",")})`) : css.removeProperty("--" + k);
  const veil = `rgba(${main.join(",")},${Math.min(100, look.dim ?? 45) / 100})`;
  const behind = isPicture(look.picture) ? `url("${pictureUrl(look.picture)}") center / cover`
    : look.gradient ? `linear-gradient(135deg, rgb(${look.gradient[0].join(",")}), rgb(${look.gradient[1].join(",")}))` : "";
  css.setProperty("--backdrop", behind ? `linear-gradient(${veil}, ${veil}), ${behind}` : "none");
}

function messageHtml(m, prev) {
  const grouped = prev && prev.author_name === m.author_name && m.time - prev.time < 300;
  const member = [...S.members.values()].find((x) => x.id === m.author);
  const p = member ? member.profile : { name: m.author_name };
  const t = new Date(m.time * 1000);
  let att = "";
  if (m.attachment) {
    const a = m.attachment;
    att = a.image
      ? `<img class="pic" loading="lazy" src="${fileUrl(a)}" alt="${esc(a.name)}" data-full="${fileUrl(a)}">`
      : `<a class="file" href="${fileUrl(a)}" download="${esc(a.name)}">📄 <span>${esc(a.name)}<br><span class="small muted">${fmtSize(a.size)}</span></span></a>`;
  }
  return `<div class="msg${grouped ? " grouped" : ""}">${grouped ? `<span style="width:40px;flex:none"></span>` : avatarHtml(p, 40)}
    <div class="body">${grouped ? "" : `<span class="name" style="color:${nameColor(p)}">${esc(m.author_name)}</span><span class="time">${t.toLocaleString([], { hour: "2-digit", minute: "2-digit", month: "short", day: "numeric" })}</span>`}
    ${isPicture(m.sticker?.id) ? emojiImg(m.sticker, "sticker") : m.text ? textHtml(m) : ""}${att}</div></div>`;
}

function renderMessages(box, channel) {
  const list = S.messages.get(channel) || [];
  const ch = S.channels.find((c) => c.id === channel);
  let html = `<h2 style="margin:4px 0">${ch?.kind === "Voice" ? "🔊 " : "# "}${esc(ch?.name || "")}</h2><p class="muted small">${ch?.kind === "Voice" ? "The call's own chat." : "Messages, pictures and files posted here are kept by the host."}</p>`;
  list.forEach((m, i) => (html += messageHtml(m, list[i - 1])));
  box.innerHTML = html;
  box.dataset.count = list.length;
  box.scrollTop = box.scrollHeight;
}
function appendMessages() {
  const box = $("#messages");
  if (!box) return;
  const list = S.messages.get(S.view.id) || [];
  const atBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 80;
  for (let i = Number(box.dataset.count || 0); i < list.length; i++) box.insertAdjacentHTML("beforeend", messageHtml(list[i], list[i - 1]));
  box.dataset.count = list.length;
  if (atBottom) box.scrollTop = box.scrollHeight;
}

// ---------------------------------------------------------------- layout

function layout() {
  $("#app").innerHTML = `<div class="shell">
    <aside class="side" id="side"></aside>
    <section class="main" id="main"></section>
    <aside class="members" id="members"></aside></div>`;
  renderSide(); renderMain(); renderMembers();
  document.addEventListener("click", (e) => {
    if (e.target.matches("img.pic")) showPicture(e.target.dataset.full);
  });
}

function closeDrawers() { $("#side")?.classList.remove("open"); $("#members")?.classList.remove("open"); }

function renderSide() {
  const side = $("#side");
  if (!side) return;
  const me = S.members.get(S.me);
  const text = S.channels.filter((c) => c.kind !== "Voice");
  const voice = S.channels.filter((c) => c.kind === "Voice");
  let h = `<div class="head"><b>${esc(S.settings.name)}</b> ${S.admin ? `<span class="pill host">HOST</span>` : ""}
    ${S.admin ? `<button class="icon" id="srvset" title="Server settings">⚙</button>` : ""}</div><div class="list">`;
  h += `<div class="section">TEXT CHANNELS</div>`;
  for (const c of text) {
    const n = S.unread.get(c.id) || 0;
    h += `<div class="chan${S.view.kind === "text" && S.view.id === c.id ? " sel" : ""}" data-text="${c.id}"># ${esc(c.name)}${n ? `<span class="badge">${n}</span>` : ""}</div>`;
  }
  h += `<div class="section">VOICE CHANNELS</div>`;
  for (const c of voice) {
    const inCall = [...S.members.values()].filter((m) => m.call === c.id);
    h += `<div class="chan${S.view.kind === "call" && S.view.id === c.id ? " sel" : ""}" data-call="${c.id}">🔊 ${esc(c.name)}${(S.unread.get(c.id) || 0) ? `<span class="badge">${S.unread.get(c.id)}</span>` : ""}</div>`;
    for (const m of inCall) {
      h += `<div class="voicemember" data-member="${m.id}">${avatarHtml(m.profile, 22, talking(m.id))} ${esc(m.profile.name)} ${m.deafened ? "🎧" : m.muted ? "🔇" : ""}</div>`;
      if (m.stream) h += `<div class="streamrow" data-watch="${m.id}">🖥 <span>${esc(m.profile.name)}'s screen</span> <span class="pill">LIVE</span></div>`;
    }
  }
  for (const m of S.members.values()) if (m.stream && !m.call) h += `<div class="streamrow" data-watch="${m.id}">🖥 ${esc(m.profile.name)}'s screen <span class="pill">LIVE</span></div>`;
  h += `</div><div class="me"><div class="row" style="gap:8px">${avatarHtml(profile(), 34, S.call && S.micOpen)}
    <div style="flex:3;min-width:0"><b>${esc(profile().name)}</b><div class="small muted">${S.call ? "In a call" : esc(profile().status || store.get("device", ""))}</div></div>
    ${S.call
      ? `<button class="icon" id="mute" title="Mute">${S.muted ? "🔇" : "🎤"}</button><button class="icon" id="deaf" title="Deafen">${S.deafened ? "🔕" : "🎧"}</button><button class="icon" id="leave" title="Leave call" style="color:var(--live)">✆</button>`
      : `<button class="icon" id="prof" title="Edit profile">✎</button><button class="icon" id="notif" title="Notifications">🔔</button><button class="icon" id="uset" title="Settings">⚙</button>`}
    </div></div>`;
  side.innerHTML = h;
  side.querySelectorAll("[data-text]").forEach((el) => (el.onclick = () => { S.view = { kind: "text", id: +el.dataset.text }; S.unread.delete(S.view.id); closeDrawers(); renderSide(); renderMain(); }));
  side.querySelectorAll("[data-call]").forEach((el) => (el.onclick = () => { S.view = { kind: "call", id: +el.dataset.call }; S.unread.delete(S.view.id); closeDrawers(); renderSide(); renderMain(); }));
  side.querySelectorAll("[data-watch]").forEach((el) => (el.onclick = () => { watch(+el.dataset.watch); closeDrawers(); }));
  side.querySelectorAll("[data-member]").forEach((el) => (el.onclick = () => memberMenu(+el.dataset.member)));
  $("#mute") && ($("#mute").onclick = () => { S.muted = !S.muted; send({ type: "VoiceState", muted: S.muted, deafened: S.deafened }); renderSide(); });
  $("#deaf") && ($("#deaf").onclick = () => { S.deafened = !S.deafened; send({ type: "VoiceState", muted: S.muted, deafened: S.deafened }); renderSide(); });
  $("#leave") && ($("#leave").onclick = leaveCall);
  $("#prof") && ($("#prof").onclick = profileDialog);
  $("#notif") && ($("#notif").onclick = notifyDialog);
  $("#uset") && ($("#uset").onclick = profileDialog);
  $("#srvset") && ($("#srvset").onclick = serverDialog);
}

function renderMembers() {
  const box = $("#members");
  if (!box) return;
  let h = `<div class="section">ONLINE — ${S.members.size}</div>`;
  for (const m of S.members.values()) {
    h += `<div class="member" data-member="${m.id}">${avatarHtml(m.profile, 32, talking(m.id))}
      <div style="min-width:0;flex:1"><div style="color:${nameColor(m.profile)};font-weight:700">${esc(m.profile.name)} ${m.is_host ? `<span class="pill host">HOST</span>` : ""}</div>
      <div class="small muted">${m.stream ? "Sharing their screen" : m.call ? "In a call" : esc(m.profile.status || m.device || "Online")}</div></div>
      ${m.stream ? `<span class="pill">LIVE</span>` : ""}</div>`;
  }
  box.innerHTML = h;
  box.querySelectorAll("[data-member]").forEach((el) => (el.onclick = () => memberMenu(+el.dataset.member)));
}

function renderMain() {
  const main = $("#main");
  if (!main) return;
  const ch = S.channels.find((c) => c.id === S.view.id);
  const top = `<div class="top"><button class="icon mobile-only" id="menu">☰</button><div class="title">${S.view.kind === "watch" ? "🖥 " + esc(S.members.get(S.watching)?.profile.name || "") + "'s screen" : (ch?.kind === "Voice" ? "🔊 " : "# ") + esc(ch?.name || "")}</div>
    <button class="icon mobile-only" id="people">👥</button></div>`;
  if (S.view.kind === "watch") {
    const vol = store.get("svol:" + memberKey(S.watching), 1);
    main.innerHTML = top + `<div class="viewer"><img id="streamimg" alt="">
      <div class="bar"><span class="pill">LIVE</span><span class="small" id="sstats"></span><span style="flex:1"></span>
      🔊 <input type="range" min="0" max="2" step="0.05" value="${vol}" id="svol" style="width:110px">
      <button id="full">⛶</button><button id="stopw">✖</button></div></div>`;
    $("#svol").oninput = (e) => { store.set("svol:" + memberKey(S.watching), +e.target.value); applyVolumes(); };
    $("#full").onclick = () => $(".viewer").requestFullscreen?.();
    $("#stopw").onclick = () => { const back = S.backView || { kind: "text", id: firstText() }; stopWatching(); S.view = back; renderMain(); };
  } else {
    const isCall = S.view.kind === "call";
    let stage = "";
    if (isCall) {
      const inCall = [...S.members.values()].filter((m) => m.call === S.view.id);
      stage = `<div class="stage">${inCall.map((m) => `<div class="tile${talking(m.id) ? " talking" : ""}" data-member="${m.id}">${avatarHtml(m.profile, 56, talking(m.id))}<div class="label">${esc(m.profile.name)}</div><div class="icons">${m.deafened ? "🎧" : m.muted ? "🔇" : ""}</div></div>
        ${m.stream ? `<div class="tile stream" data-watch="${m.id}">🖥<div class="label">${esc(m.profile.name)}'s screen</div><span class="pill">LIVE · tap to watch</span></div>` : ""}`).join("") || `<p class="muted">Nobody is here yet.</p>`}</div>
        <div class="callbar">${S.call === S.view.id
          ? `<button id="cmute">${S.muted ? "🔇 Unmute" : "🎤 Mute"}</button><button id="cdeaf">${S.deafened ? "🔕 Undeafen" : "🎧 Deafen"}</button><button class="danger" id="cleave">Leave call</button>
             <span class="small muted" style="align-self:center">${S.micNote || ""}</span>`
          : `<button class="go" id="cjoin">Join call</button>`}</div>`;
    }
    main.innerHTML = top + stage + `<div class="messages" id="messages"></div>
      <div class="composer"><div id="upl"></div><div class="box"><button class="icon" id="attach" title="Send files">＋</button>
      <textarea id="text" rows="1" placeholder="Message ${isCall ? "the call" : "#" + esc(ch?.name || "")}"></textarea><button class="icon" id="emojis" title="Emojis and stickers">😊</button><button class="accent" id="sendbtn">Send</button></div>
      <input type="file" id="file" multiple class="hidden"></div>`;
    renderMessages($("#messages"), S.view.id);
    const ta = $("#text");
    const doSend = () => { const t = ta.value.trim(); if (t) send({ type: "Send", channel: S.view.id, text: t, emojis: emojisIn(t) }); ta.value = ""; ta.style.height = ""; };
    ta.onkeydown = (e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); doSend(); } };
    ta.oninput = () => { ta.style.height = "auto"; ta.style.height = Math.min(ta.scrollHeight, 140) + "px"; };
    $("#sendbtn").onclick = doSend;
    $("#emojis").onclick = () => emojiPicker(ta);
    $("#attach").onclick = () => $("#file").click();
    $("#file").onchange = (e) => { for (const f of e.target.files) upload(f, S.view.id); e.target.value = ""; };
    main.querySelectorAll("[data-watch]").forEach((el) => (el.onclick = () => watch(+el.dataset.watch)));
    main.querySelectorAll(".tile[data-member]").forEach((el) => (el.onclick = () => memberMenu(+el.dataset.member)));
    $("#cjoin") && ($("#cjoin").onclick = () => joinCall(S.view.id));
    $("#cleave") && ($("#cleave").onclick = leaveCall);
    $("#cmute") && ($("#cmute").onclick = () => { S.muted = !S.muted; send({ type: "VoiceState", muted: S.muted, deafened: S.deafened }); renderMain(); renderSide(); });
    $("#cdeaf") && ($("#cdeaf").onclick = () => { S.deafened = !S.deafened; send({ type: "VoiceState", muted: S.muted, deafened: S.deafened }); renderMain(); renderSide(); });
    renderUploads();
  }
  $("#menu") && ($("#menu").onclick = () => $("#side").classList.add("open"));
  $("#people") && ($("#people").onclick = () => $("#members").classList.add("open"));
  main.onclick = (e) => { if (!e.target.closest(".side,.members")) {} };
}
document.addEventListener("click", (e) => {
  if (!e.target.closest("#side") && !e.target.closest("#menu")) $("#side")?.classList.remove("open");
  if (!e.target.closest("#members") && !e.target.closest("#people")) $("#members")?.classList.remove("open");
});

// ---------------------------------------------------------------- files

function upload(file, channel) {
  const max = (S.settings.max_upload_mb || 0) * 1024 * 1024;
  if (max && file.size > max) return toast(`"${file.name}" is too big: this host accepts files up to ${S.settings.max_upload_mb} MB.`);
  const u = { name: file.name, size: file.size, sent: 0, failed: "" };
  S.uploads.push(u);
  const xhr = new XMLHttpRequest();
  xhr.open("POST", `/upload?t=${encodeURIComponent(S.token)}&channel=${channel}&name=${encodeURIComponent(file.name)}`);
  xhr.upload.onprogress = (e) => { u.sent = e.loaded; renderUploads(); };
  xhr.onload = () => { if (xhr.status === 200) S.uploads.splice(S.uploads.indexOf(u), 1); else u.failed = xhr.responseText || "Upload failed"; renderUploads(); };
  xhr.onerror = () => { u.failed = "The upload broke off"; renderUploads(); };
  xhr.send(file);
  renderUploads();
}

// One combined bar that never moves backwards (the original updater's progress rule).
function renderUploads() {
  const box = $("#upl");
  if (!box) return;
  const active = S.uploads.filter((u) => !u.failed);
  if (!active.length) S.uploadShown = 0;
  else {
    const share = active.reduce((a, u) => a + (u.size ? Math.min(u.sent / u.size, 1) : 1), 0) / Math.max(active.length, 1);
    S.uploadShown = Math.max(S.uploadShown, share);
  }
  box.innerHTML = (active.length ? `<div class="small muted">Uploading ${active.length === 1 ? esc(active[0].name) : active.length + " files"}</div><div class="progress"><div style="width:${(S.uploadShown * 100).toFixed(1)}%"></div></div>` : "")
    + S.uploads.filter((u) => u.failed).map((u) => `<div class="small" style="color:var(--live)">Couldn't send ${esc(u.name)}: ${esc(u.failed)}</div>`).join("");
}

function showPicture(url) {
  const o = document.createElement("div");
  o.className = "overlay";
  o.innerHTML = `<img class="bigpic" src="${url}">`;
  o.onclick = () => o.remove();
  document.body.appendChild(o);
}

// ---------------------------------------------------------------- watching streams

function watch(user) {
  if (S.watching && S.watching !== user) send({ type: "Unwatch", user: S.watching });
  if (S.view.kind !== "watch") S.backView = S.view;
  S.watching = user;
  S.view = { kind: "watch", id: S.view.id };
  send({ type: "Watch", user });
  unlockAudio();
  renderMain();
}
function stopWatching() {
  if (S.watching) send({ type: "Unwatch", user: S.watching });
  S.watching = 0;
  if (S.view.kind === "watch") { S.view = S.backView || { kind: "text", id: firstText() }; renderMain(); }
}
setInterval(() => { const s = $("#sstats"); if (s) s.textContent = `${S.frames.length} pictures/s · preview quality in the browser`; }, 1000);

// ---------------------------------------------------------------- voice

let ctx = null;
const sources = new Map(); // "user:stream" -> {gain, next}
function unlockAudio() {
  if (!ctx) { try { ctx = new (window.AudioContext || window.webkitAudioContext)(); } catch { return; } }
  if (ctx.state === "suspended") ctx.resume();
}
const memberKey = (id) => { const m = S.members.get(id); return m ? (m.account || m.profile.name) : String(id); };
function volumeFor(user, isStream) {
  const k = memberKey(user);
  return store.get((isStream ? "svol:" : "vol:") + k, 1) * (S.deafened ? 0 : 1);
}
function applyVolumes() { for (const [key, s] of sources) { const [u, st] = key.split(":"); s.gain.gain.value = volumeFor(+u, st === "1"); } }
function playPcm(user, isStream, bytes) {
  if (!ctx) return;
  const key = user + ":" + (isStream ? 1 : 0);
  let s = sources.get(key);
  if (!s) { const g = ctx.createGain(); g.connect(ctx.destination); s = { gain: g, next: 0 }; sources.set(key, s); }
  s.gain.gain.value = volumeFor(user, isStream);
  const n = bytes.length >> 1;
  const buf = ctx.createBuffer(1, n, 16000);
  const ch = buf.getChannelData(0);
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  for (let i = 0; i < n; i++) ch[i] = dv.getInt16(i * 2, true) / 32768;
  const src = ctx.createBufferSource();
  src.buffer = buf;
  src.connect(s.gain);
  const now = ctx.currentTime;
  // Small jitter buffer (60 ms); if far behind or ahead, start fresh.
  if (s.next < now || s.next > now + 0.3) s.next = now + 0.06;
  src.start(s.next);
  s.next += buf.duration;
}
const talking = (id) => {
  if (id === S.me) return !!(S.call && S.micOpen);
  const t = S.lastHeard.get(id);
  return t && performance.now() - t < 300;
};
let redrawTimer = null;
function markHeard(user) {
  const was = talking(user);
  S.lastHeard.set(user, performance.now());
  if (!was) redrawTalking();
}
function redrawTalking() {
  clearTimeout(redrawTimer);
  renderSide(); renderMembers();
  document.querySelectorAll(".tile[data-member]").forEach((el) => { const on = talking(+el.dataset.member); el.classList.toggle("talking", on); el.querySelector(".av")?.classList.toggle("talking", on); });
  redrawTimer = setTimeout(redrawTalking, 350);
}

function joinCall(channel) {
  unlockAudio();
  S.call = channel;
  send({ type: "VoiceState", muted: S.muted, deafened: S.deafened });
  send({ type: "JoinCall", channel });
  startMic();
  renderSide(); renderMain();
}
function leaveCall() {
  S.call = null;
  send({ type: "LeaveCall" });
  stopMic();
  renderSide(); renderMain();
}

let mic = null;
async function startMic() {
  S.micNote = "";
  if (!navigator.mediaDevices?.getUserMedia) {
    S.micNote = "Listening only: talking from a browser needs a secure (https) address.";
    renderMain();
    return;
  }
  try {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
    const src = ctx.createMediaStreamSource(stream);
    const proc = ctx.createScriptProcessor(4096, 1, 1);
    const ratio = ctx.sampleRate / 16000;
    let carry = [], hold = 0;
    proc.onaudioprocess = (e) => {
      const input = e.inputBuffer.getChannelData(0);
      for (let i = 0; i < input.length; i += ratio) carry.push(input[Math.floor(i)]);
      while (carry.length >= 320) {
        const frame = carry.splice(0, 320);
        const rms = Math.sqrt(frame.reduce((a, v) => a + v * v, 0) / frame.length);
        const db = 20 * Math.log10(rms + 1e-9);
        hold = db > store.get("gate", -50) ? 20 : Math.max(0, hold - 1);
        const open = hold > 0 && !S.muted && !S.deafened && S.call;
        if (open !== S.micOpen) { S.micOpen = open; redrawTalking(); }
        if (!open) continue;
        const out = new Uint8Array(1 + 640);
        out[0] = CODEC_PCM16K;
        const dv = new DataView(out.buffer);
        frame.forEach((v, i) => dv.setInt16(1 + i * 2, Math.max(-1, Math.min(1, v)) * 32767, true));
        sendBinary(K_AUDIO, out);
      }
    };
    const silent = ctx.createGain();
    silent.gain.value = 0;
    src.connect(proc); proc.connect(silent); silent.connect(ctx.destination);
    mic = { stream, proc };
  } catch (e) {
    S.micNote = "Microphone unavailable: " + e.message;
    renderMain();
  }
}
function stopMic() {
  if (mic) { mic.stream.getTracks().forEach((t) => t.stop()); mic.proc.disconnect(); mic = null; }
  S.micOpen = false;
}

function beep() {
  unlockAudio();
  if (!ctx) return;
  const o = ctx.createOscillator(), g = ctx.createGain();
  o.frequency.value = 880; g.gain.value = 0.08;
  o.connect(g); g.connect(ctx.destination);
  o.start(); o.stop(ctx.currentTime + 0.12);
}

// ---------------------------------------------------------------- dialogs

function dialog(html, onReady) {
  const o = document.createElement("div");
  o.className = "overlay";
  o.innerHTML = `<div class="dialog">${html}</div>`;
  o.onclick = (e) => { if (e.target === o) o.remove(); };
  document.body.appendChild(o);
  onReady(o, () => o.remove());
}

function memberMenu(id) {
  const m = S.members.get(id);
  if (!m) return;
  const k = memberKey(id);
  dialog(`<div class="row" style="gap:12px">${avatarHtml(m.profile, 64)}<div style="flex:3"><h2 style="color:${nameColor(m.profile)}">${esc(m.profile.name)}</h2>
    <div class="muted small">${esc(m.profile.status || "")}</div><div class="muted small">${esc(m.device || "")}${m.web ? " · web" : ""}</div></div></div>
    ${id !== S.me ? `<label>VOICE VOLUME</label><input type="range" min="0" max="2" step="0.05" id="v" value="${store.get("vol:" + k, 1)}">
    <label>STREAM VOLUME</label><input type="range" min="0" max="2" step="0.05" id="sv" value="${store.get("svol:" + k, 1)}">` : ""}
    <div class="row" style="margin-top:14px">${m.stream && id !== S.me ? `<button class="accent" id="w">Watch stream</button>` : ""}<button id="c">Close</button></div>`, (o, close) => {
    $("#v", o) && ($("#v", o).oninput = (e) => { store.set("vol:" + k, +e.target.value); applyVolumes(); });
    $("#sv", o) && ($("#sv", o).oninput = (e) => { store.set("svol:" + k, +e.target.value); applyVolumes(); });
    $("#w", o) && ($("#w", o).onclick = () => { close(); watch(id); });
    $("#c", o).onclick = close;
  });
}

function profileDialog() {
  const p = profile();
  const a = account();
  dialog(`<h2>Your profile</h2>
    <div class="row" style="gap:12px"><span id="avprev">${avatarHtml(p, 72)}</span><div style="flex:3"><button id="pick">Choose picture</button> <button id="noav">Remove</button></div></div>
    <input type="file" accept="image/*" id="avfile" class="hidden">
    <label>NAME</label><input id="pname" maxlength="32" value="${esc(p.name)}">
    <label>STATUS</label><input id="pstatus" maxlength="80" placeholder="What are you up to?" value="${esc(p.status || "")}">
    <label>NAME COLOUR</label><input type="color" id="pcolor" value="${p.color ? "#" + p.color.map((c) => c.toString(16).padStart(2, "0")).join("") : "#e07a3f"}" style="height:40px">
    <label>ACCOUNT NUMBER</label><div class="number" id="anum">${"•••• ".repeat(3)}${a.slice(-4)}</div><button id="ashow">Show</button>
    <label>THIS DEVICE</label><input id="pdev" maxlength="40" value="${esc(store.get("device", guessDevice()))}">
    <label>MICROPHONE SENSITIVITY</label><input type="range" min="-80" max="-10" step="1" id="gate" value="${store.get("gate", -50)}">
    <div class="row" style="margin-top:14px"><button class="accent" id="save">Save</button><button id="out">Sign out</button></div>`, (o, close) => {
    let avatar = p.avatar;
    $("#pick", o).onclick = () => $("#avfile", o).click();
    $("#noav", o).onclick = () => { avatar = null; $("#avprev", o).innerHTML = avatarHtml({ ...p, avatar: null }, 72); };
    $("#avfile", o).onchange = (e) => {
      const f = e.target.files[0];
      if (!f) return;
      const img = new Image();
      img.onload = () => {
        const c = document.createElement("canvas");
        c.width = c.height = 96;
        const s = Math.min(img.width, img.height);
        c.getContext("2d").drawImage(img, (img.width - s) / 2, (img.height - s) / 2, s, s, 0, 0, 96, 96);
        avatar = c.toDataURL("image/png").split(",")[1];
        $("#avprev", o).innerHTML = avatarHtml({ ...p, avatar }, 72);
      };
      img.src = URL.createObjectURL(f);
    };
    $("#ashow", o).onclick = () => ($("#anum", o).textContent = fmtNumber(a));
    $("#gate", o).oninput = (e) => store.set("gate", +e.target.value);
    $("#save", o).onclick = () => {
      const hex = $("#pcolor", o).value;
      const np = { name: $("#pname", o).value.trim() || p.name, avatar, status: $("#pstatus", o).value.trim(), color: [1, 3, 5].map((i) => parseInt(hex.substr(i, 2), 16)) };
      store.set("profile", np);
      store.set("device", $("#pdev", o).value.trim() || guessDevice());
      send({ type: "UpdateProfile", profile: np });
      close(); renderSide();
    };
    $("#out", o).onclick = () => { if (confirm("Sign out on this device? Write down your account number first.")) { store.set("account", ""); S.ws?.close(); S.ws = null; close(); signInScreen(); } };
  });
}

function notifyDialog() {
  const mode = store.get("notify", "all");
  dialog(`<h2>Notifications</h2>
    <label>TELL ME ABOUT</label>
    <select id="nm"><option value="all">Every new message</option><option value="mentions">Only when someone writes @${esc(profile().name)}</option><option value="off">Nothing</option></select>
    <label><input type="checkbox" id="ns" style="width:auto"> Play a sound</label>
    <p class="small muted" id="nperm"></p>
    <div class="row" style="margin-top:10px"><button id="nallow">Allow system notifications</button><button class="accent" id="nok">Done</button></div>`, (o, close) => {
    $("#nm", o).value = mode;
    $("#ns", o).checked = store.get("notifySound", true);
    const perm = "Notification" in window ? Notification.permission : "unavailable";
    $("#nperm", o).textContent = perm === "unavailable" ? "This browser only shows notifications on secure (https) pages; you'll still get in-app alerts." : "System notifications: " + perm;
    $("#nallow", o).onclick = () => "Notification" in window && Notification.requestPermission().then((p) => ($("#nperm", o).textContent = "System notifications: " + p));
    $("#nok", o).onclick = () => { store.set("notify", $("#nm", o).value); store.set("notifySound", $("#ns", o).checked); close(); };
  });
}

function serverDialog() {
  const st = S.settings;
  const chans = S.channels.map((c) => `<div class="row" style="margin:4px 0"><span style="flex:none">${c.kind === "Voice" ? "🔊" : "#"}</span><input data-ren="${c.id}" value="${esc(c.name)}"><button data-del="${c.id}" style="flex:none">✖</button></div>`).join("");
  dialog(`<h2>Server settings</h2>
    <label>SERVER NAME</label><input id="sname" value="${esc(st.name)}">
    <label>LARGEST FILE (MB)</label><input id="smax" type="number" min="1" value="${st.max_upload_mb}">
    <label>PASSWORD (LEAVE EMPTY TO KEEP IT ${st.has_password ? "SET" : "OFF"})</label><input id="spw" type="password">
    <p class="small muted">The port (${st.port}) is changed on the host computer, in the Hearth app's Host page.</p>
    <label>CHANNELS</label>${chans}
    <div class="row"><input id="newc" placeholder="new channel"><select id="newk" style="flex:none;width:auto"><option value="Text">Text</option><option value="Voice">Voice</option></select><button id="addc" style="flex:none">Add</button></div>
    <div class="row" style="margin-top:14px"><button class="accent" id="ssave">Save</button><button id="sclose">Close</button></div>`, (o, close) => {
    o.querySelectorAll("[data-ren]").forEach((el) => (el.onchange = () => send({ type: "RenameChannel", id: +el.dataset.ren, name: el.value })));
    o.querySelectorAll("[data-del]").forEach((el) => (el.onclick = () => { if (confirm("Delete this channel?")) { send({ type: "DeleteChannel", id: +el.dataset.del }); close(); } }));
    $("#addc", o).onclick = () => { const n = $("#newc", o).value.trim(); if (n) { send({ type: "CreateChannel", name: n, kind: $("#newk", o).value }); close(); } };
    $("#ssave", o).onclick = () => { const pw = $("#spw", o).value; send({ type: "UpdateServer", name: $("#sname", o).value, max_upload_mb: +$("#smax", o).value || st.max_upload_mb, password: pw ? pw : null }); close(); };
    $("#sclose", o).onclick = close;
  });
}

function toast(text) {
  const t = document.createElement("div");
  t.className = "toast";
  t.textContent = text;
  document.body.appendChild(t);
  setTimeout(() => t.remove(), 5000);
}

// ---------------------------------------------------------------- start

if ("serviceWorker" in navigator) navigator.serviceWorker.register("/sw.js").catch(() => {});
if (account() && profile().name) connect();
else signInScreen();
