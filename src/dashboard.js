import RFB from "/novnc/core/rfb.js";

const $ = (id) => document.getElementById(id);
const MIN_RECONNECT_MS = 1000;
const MAX_RECONNECT_MS = 10000;
const OVERDUE_NOTE_SECONDS = 30;

let desktops = [];
let loaded = false;
let rfb = null;
let targetId = null;
let connectedId = null;
let reconnectTimer = null;
let reconnectDelayMs = MIN_RECONNECT_MS;
let busy = false;
let sending = false;
let refreshing = false;
let refreshQueued = false;
let stateGeneration = 0;
let connection = null;
let ready = false;
let shownDraft = null;
const drafts = new Map();

function selectedId() {
  const id = new URLSearchParams(location.search).get("desktop");
  if (id) return id;
  return desktops.length > 0 ? desktops[0].Id : null;
}

function select(id) {
  const url = new URL(location.href);
  url.searchParams.set("desktop", id);
  history.pushState(null, "", url);
  render();
}

function clearReconnect() {
  if (reconnectTimer !== null) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
}

function openVnc(id) {
  clearReconnect();
  connectedId = id;
  stateGeneration += 1;
  const scheme = location.protocol === "https:" ? "wss" : "ws";
  $("connection").textContent = "Connecting…";
  connection = Array.from(crypto.getRandomValues(new Uint8Array(16)), byte =>
    byte.toString(16).padStart(2, "0")).join("");
  const client = new RFB($("screen"), `${scheme}://${location.host}/api/desktops/${id}/vnc?connection=${connection}`);
  rfb = client;
  rfb.viewOnly = true;
  rfb.scaleViewport = true;
  rfb.focusOnClick = false;
  rfb.addEventListener("connect", () => {
    if (rfb !== client) return;
    ready = true;
    reconnectDelayMs = MIN_RECONNECT_MS;
    $("connection").textContent = "Connected.";
    refresh();
  });
  rfb.addEventListener("disconnect", (e) => {
    if (rfb !== client) return;
    ready = false;
    connection = null;
    rfb = null;
    connectedId = null;
    stateGeneration += 1;
    const prefix = e.detail.clean ? "Disconnected." : "The connection to the desktop was lost.";
    if (targetId === id) {
      const delay = reconnectDelayMs;
      reconnectDelayMs = Math.min(MAX_RECONNECT_MS, reconnectDelayMs * 2);
      const seconds = Math.round(delay / 100) / 10;
      $("connection").textContent = `${prefix} Reconnecting in ${seconds}s…`;
      reconnectTimer = setTimeout(() => {
        reconnectTimer = null;
        if (targetId === id) openVnc(id);
      }, delay);
    } else {
      $("connection").textContent = prefix;
    }
    render();
  });
}

function connect(id) {
  if (targetId !== id) {
    disconnect();
    targetId = id;
    reconnectDelayMs = MIN_RECONNECT_MS;
    openVnc(id);
    return;
  }
  if (connectedId === id || reconnectTimer !== null) return;
  openVnc(id);
}

function disconnect() {
  clearReconnect();
  targetId = null;
  ready = false;
  connection = null;
  connectedId = null;
  stateGeneration += 1;
  if (rfb) {
    const old = rfb;
    rfb = null;
    old.disconnect();
  }
}

function badgeClass(desktop) {
  if (desktop.Paused) return "paused";
  if (desktop.PendingApproval) return "approval";
  return "running";
}

function badgeLabel(desktop) {
  if (desktop.ResumePending) return "Waiting to resume";
  if (desktop.Paused) return "Paused";
  if (desktop.PendingApproval) return "Waiting for approval";
  return "Running";
}

function noteOverdue(desktop) {
  return desktop.PendingNotes > 0 && desktop.OldestNoteSeconds >= OVERDUE_NOTE_SECONDS;
}

function notesLabel(count) {
  return `${count} ${count === 1 ? "note" : "notes"}`;
}

function durationLabel(seconds) {
  return seconds < 120 ? `${seconds} seconds` : `${Math.floor(seconds / 60)} minutes`;
}

function renderList(current) {
  const list = $("list");
  list.replaceChildren(...desktops.map((d) => {
    const li = document.createElement("li");
    const a = document.createElement("a");
    a.href = `?desktop=${encodeURIComponent(d.Id)}`;
    if (d.Id === current) a.setAttribute("aria-current", "page");
    a.addEventListener("click", (e) => { e.preventDefault(); select(d.Id); });
    const name = document.createElement("span");
    name.textContent = d.Id;
    const size = document.createElement("span");
    size.className = "size";
    size.textContent = d.Width > 0 && d.Height > 0 ? `${d.Width}×${d.Height}` : "";
    const badge = document.createElement("span");
    badge.className = `badge ${badgeClass(d)}`;
    badge.textContent = badgeLabel(d);
    a.append(name, size, badge);
    if (d.PendingNotes > 0) {
      const notes = document.createElement("span");
      notes.className = noteOverdue(d) ? "badge overdue" : "badge notes";
      notes.textContent = notesLabel(d.PendingNotes);
      notes.title = "Notes that wait for the agent's next tool call";
      a.append(notes);
    }
    li.append(a);
    return li;
  }));
  $("list-empty").hidden = !loaded || desktops.length > 0;
}

function render() {
  const current = selectedId();
  renderList(current);
  const desktop = desktops.find((d) => d.Id === current);
  $("viewer").hidden = !desktop;
  $("gone").hidden = !loaded || !current || Boolean(desktop);
  $("gone").textContent = `Desktop ${current} is not running.`;
  if (!desktop) { disconnect(); return; }
  $("title").textContent = `Desktop ${desktop.Id}`;
  $("screen-frame").style.aspectRatio =
    desktop.Width > 0 && desktop.Height > 0 ? `${desktop.Width} / ${desktop.Height}` : "";
  const status = $("status");
  status.replaceChildren();
  const badge = document.createElement("span");
  badge.className = `badge ${badgeClass(desktop)}`;
  badge.textContent = badgeLabel(desktop);
  status.append(badge, document.createTextNode(desktop.Paused
    ? ` The agent's input tools return an error: ${desktop.PausedReason}.`
    : desktop.PendingApproval ? " The agent is waiting for a decision." : " The agent can use the pointer and the keyboard."));
  $("stop").disabled = busy || (desktop.Paused && !desktop.ResumePending);
  $("stop").title = desktop.ResumePending ? "Cancel the pending resume."
    : desktop.Paused ? "The agent is already paused." : "Pause the agent: its input tools return an error until you resume it.";
  $("resume").disabled = busy || !desktop.Paused || desktop.ResumePending || desktop.TakingOver;
  $("resume").title = desktop.TakingOver ? "Use Give back to end takeover and resume."
    : desktop.ResumePending ? "Resume is already queued."
    : desktop.Paused ? "Let the agent use its input tools again." : "The agent is not paused.";
  renderCompose(desktop);
  connect(desktop.Id);
  renderApproval(desktop);
  const input = ready && desktop.OwnsTakeover && !busy;
  $("takeover").disabled = busy || !ready || (desktop.TakingOver && !desktop.OwnsTakeover);
  $("takeover").textContent = desktop.OwnsTakeover ? "Give back"
    : desktop.TakingOver ? "Another tab has control" : "Take over";
  if (rfb) {
    rfb.viewOnly = !input;
    rfb.focusOnClick = input;
  }
}

let shownApproval = null;

function currentDesktop() {
  return desktops.find((desktop) => desktop.Id === selectedId());
}

function renderApproval(desktop) {
  const request = desktop.PendingApproval;
  const id = request ? `${desktop.Id}/${request.Id}` : null;
  if (id !== shownApproval) {
    $("approval-edit").hidden = true;
    $("approval-text").value = "";
    shownApproval = id;
  }
  $("approval").hidden = !request;
  const box = $("approval-box");
  const canvas = $("screen").querySelector("canvas");
  const hasGeometry = Boolean(request?.Bounds && canvas && desktop.Width > 0 && desktop.Height > 0);
  box.hidden = !hasGeometry;
  if (!request) return;
  const target = [request.Target?.Application, request.Target?.Window, request.Target?.Role,
    request.Target?.Name, request.Domain, request.Keys && `keys ${request.Keys}`,
    request.Tool === "drag" && `from (${request.X}, ${request.Y}) to (${request.ToX}, ${request.ToY})`,
    !request.Bounds && "the control is unknown"].filter(Boolean);
  $("approval-label").textContent = [`${request.Tool}: ${request.Reason}`, ...target].join(", ");
  for (const button of ["approve", "edit-approval", "reject", "cancel-approval-edit"]) {
    $(button).disabled = busy;
  }
  $("edit-approval").hidden = !["click", "type"].includes(request.Tool);
  if (hasGeometry) {
    const screen = $("screen").getBoundingClientRect();
    const frame = canvas.getBoundingClientRect();
    const {X, Y, Width, Height} = request.Bounds;
    box.style.left = `${frame.left - screen.left + frame.width * X / desktop.Width}px`;
    box.style.top = `${frame.top - screen.top + frame.height * Y / desktop.Height}px`;
    box.style.width = `${frame.width * Width / desktop.Width}px`;
    box.style.height = `${frame.height * Height / desktop.Height}px`;
  }
}

const desktopFields = `
  Id: id Width: width Height: height Pid: pid Paused: paused TakingOver: takingOver OwnsTakeover: ownsTakeover
  PausedReason: pausedReason ResumePending: resumePending UserSeatIdle: userSeatIdle PendingNotes: pendingNotes
  OldestNoteSeconds: oldestNoteSeconds
  PendingApproval: pendingApproval {
    Id: id Tool: tool Reason: reason Domain: domain X: x Y: y ToX: toX ToY: toY Keys: keys
    Target: target { Application: application Window: window Role: role Name: name }
    Bounds: bounds { X: x Y: y Width: width Height: height }
  }
`;

// A mutation returns the changed desktop or an OperationError.
const desktopResult = `
  ... on Desktop { ${desktopFields} }
  ... on OperationError { Code: code Message: message }
`;

function succeeded(result) {
  if (result.Code) throw new Error(result.Message);
  return result;
}

async function graphql(query, variables = {}) {
  const response = await fetch("/api/graphql", {
    method: "POST",
    headers: {"Content-Type": "application/json", "X-Sellaite-Connection": connection ?? ""},
    body: JSON.stringify({query, variables}),
  });
  if (!response.ok) throw new Error(`HTTP ${response.status}`);
  const result = await response.json();
  if (result.errors?.length) throw new Error(result.errors[0].message);
  return result.data;
}

async function decideApproval(decision) {
  const desktop = currentDesktop();
  if (!desktop?.PendingApproval || busy) return;
  const id = desktop.PendingApproval.Id;
  stateGeneration += 1;
  busy = true;
  render();
  $("action-error").hidden = true;
  try {
    const {decideApproval: result} = await graphql(`
      mutation($id: String!, $request: String!, $decision: ApprovalDecision!) {
        decideApproval(id: $id, requestId: $request, decision: $decision) {
          ... on ApprovalDecided { RequestId: requestId }
          ... on OperationError { Code: code Message: message }
        }
      }
    `, {id: desktop.Id, request: id, decision: {
      action: decision.Action.toUpperCase(), x: decision.X, y: decision.Y, text: decision.Text,
    }});
    succeeded(result);
    $("approval-edit").hidden = true;
  } catch (error) {
    $("action-error").textContent = error.message;
    $("action-error").hidden = false;
  } finally {
    stateGeneration += 1;
    busy = false;
    await refresh();
  }
}

$("approve").addEventListener("click", () => decideApproval({Action: "approve"}));
$("reject").addEventListener("click", () => decideApproval({Action: "reject"}));
$("edit-approval").addEventListener("click", () => {
  const desktop = currentDesktop();
  const request = desktop?.PendingApproval;
  if (!request) return;
  const click = request.Tool === "click";
  $("approval-x-label").hidden = !click;
  $("approval-y-label").hidden = !click;
  $("approval-text-label").hidden = click;
  $("approval-x").disabled = !click;
  $("approval-y").disabled = !click;
  if (click && desktop.Width > 0 && desktop.Height > 0) {
    $("approval-x").max = String(desktop.Width - 1);
    $("approval-y").max = String(desktop.Height - 1);
  } else {
    $("approval-x").removeAttribute("max");
    $("approval-y").removeAttribute("max");
  }
  $("approval-x").value = request.X ?? "";
  $("approval-y").value = request.Y ?? "";
  $("approval-text").type = request.Reason.includes("password") ? "password" : "text";
  $("approval-edit").hidden = false;
  (click ? $("approval-x") : $("approval-text")).focus();
});
$("cancel-approval-edit").addEventListener("click", () => {
  $("approval-edit").hidden = true;
});
$("approval-edit").addEventListener("submit", (event) => {
  event.preventDefault();
  decideApproval(currentDesktop()?.PendingApproval?.Tool === "click"
    ? {Action: "edit", X: $("approval-x").valueAsNumber, Y: $("approval-y").valueAsNumber}
    : {Action: "edit", Text: $("approval-text").value});
});

function renderCompose(desktop) {
  const text = $("note-text");
  if (shownDraft !== desktop.Id) {
    if (shownDraft !== null) drafts.set(shownDraft, text.value);
    text.value = drafts.get(desktop.Id) || "";
    shownDraft = desktop.Id;
    $("note-error").hidden = true;
  }
  const empty = text.value.trim() === "";
  $("send").disabled = sending || empty;
  $("send").title = empty ? "Write a note first." : "The agent reads it in the result of its next tool call.";
  const pending = desktop.PendingNotes;
  const overdue = noteOverdue(desktop);
  $("note-status").classList.toggle("overdue", overdue);
  $("note-status").textContent = overdue
    ? `Not delivered: ${pending === 1 ? "the note has" : `${pending} notes wait, the oldest has`} waited ${durationLabel(desktop.OldestNoteSeconds)}. The agent reads notes only when it calls a tool, so tell it in its own chat when it is idle.`
    : pending > 0
    ? `${pending} ${pending === 1 ? "note waits" : "notes wait"} for the agent's next tool call.`
    : "The agent reads a note once, in the result of its next tool call. Ctrl+Enter sends.";
}

async function sendNote() {
  const id = selectedId();
  const text = $("note-text");
  if (sending || text.value.trim() === "") return;
  stateGeneration += 1;
  sending = true;
  render();
  $("note-error").hidden = true;
  try {
    const {createNote: result} = await graphql(`
      mutation($id: String!, $text: String!) {
        createNote(id: $id, text: $text) { ${desktopResult} }
      }
    `, {id, text: text.value});
    const body = succeeded(result);
    stateGeneration += 1;
    desktops = desktops.map((d) => (d.Id === id ? body : d));
    if (shownDraft === id) text.value = "";
    drafts.delete(id);
  } catch (e) {
    $("note-error").textContent = `Could not send the note: ${e.message}`;
    $("note-error").hidden = false;
  } finally {
    stateGeneration += 1;
    sending = false;
    render();
  }
}

async function refresh() {
  if (busy || sending) return;
  if (refreshing) {
    refreshQueued = true;
    return;
  }
  refreshing = true;
  const gen = ++stateGeneration;
  const viewer = connection;
  try {
    const result = await graphql(`{ desktops { ${desktopFields} } }`);
    if (gen !== stateGeneration || viewer !== connection || busy || sending) return;
    desktops = result.desktops;
    loaded = true;
    if (ready) $("connection").textContent = "Connected.";
    render();
  } catch (e) {
    if (!busy && !sending) {
      $("connection").textContent = `Cannot reach the dashboard server: ${e.message}`;
    }
  } finally {
    refreshing = false;
    if (refreshQueued && !busy && !sending) {
      refreshQueued = false;
      refresh();
    } else {
      refreshQueued = false;
    }
  }
}

async function act(action) {
  const id = selectedId();
  const viewer = connection;
  stateGeneration += 1;
  busy = true;
  render();
  $("action-error").hidden = true;
  try {
    const field = {
      pause: "pauseDesktop", resume: "resumeDesktop",
      "take-over": "takeOverDesktop", "give-back": "giveBackDesktop",
    }[action];
    const {desktop: result} = await graphql(`
      mutation($id: String!) { desktop: ${field}(id: $id) { ${desktopResult} } }
    `, {id});
    if (viewer !== connection) return;
    const body = succeeded(result);
    stateGeneration += 1;
    desktops = desktops.map((d) => (d.Id === id ? body : d));
  } catch (e) {
    $("action-error").textContent = `Could not ${action.replace("-", " ")}: ${e.message}`;
    $("action-error").hidden = false;
  } finally {
    stateGeneration += 1;
    busy = false;
    render();
    refresh();
  }
}

$("compose").addEventListener("submit", (e) => { e.preventDefault(); sendNote(); });
$("note-text").addEventListener("input", render);
$("note-text").addEventListener("keydown", (e) => {
  if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); sendNote(); }
});
$("takeover").addEventListener("click", () => {
  const desktop = desktops.find((d) => d.Id === selectedId());
  if (desktop) act(desktop.TakingOver ? "give-back" : "take-over");
});
$("stop").addEventListener("click", () => act("pause"));
$("resume").addEventListener("click", () => act("resume"));
window.addEventListener("popstate", render);
window.addEventListener("resize", render);
refresh();
setInterval(refresh, 1000);
