import RFB from "/novnc/core/rfb.js";

const $ = (id) => document.getElementById(id);
let desktops = [];
let loaded = false;
let rfb = null;
let connectedId = null;
let busy = false;
let sending = false;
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

function connect(id) {
  if (connectedId === id) return;
  disconnect();
  connectedId = id;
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
    $("connection").textContent = "Connected.";
    refresh();
  });
  rfb.addEventListener("disconnect", (e) => {
    if (rfb !== client) return;
    disconnect();
    $("connection").textContent = e.detail.clean ? "Disconnected." : "The connection to the desktop was lost.";
    render();
  });
}

function disconnect() {
  ready = false;
  connection = null;
  if (rfb) {
    const old = rfb;
    rfb = null;
    old.disconnect();
  }
  connectedId = null;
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
    size.textContent = `${d.Width}×${d.Height}`;
    const badge = document.createElement("span");
    badge.className = `badge ${d.Paused ? "paused" : "running"}`;
    badge.textContent = d.ResumePending ? "Waiting to resume" : d.Paused ? "Paused" : "Running";
    a.append(name, size, badge);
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
  const status = $("status");
  status.replaceChildren();
  const badge = document.createElement("span");
  badge.className = `badge ${desktop.Paused ? "paused" : "running"}`;
  badge.textContent = desktop.ResumePending ? "Waiting to resume"
    : desktop.Paused ? "Paused" : desktop.PendingApproval ? "Waiting for approval" : "Running";
  status.append(badge, document.createTextNode(desktop.Paused
    ? ` The agent's click, type and key return an error: ${desktop.PausedReason}.`
    : desktop.PendingApproval ? " The agent is waiting for a decision." : " The agent can click, type and press keys."));
  $("stop").disabled = busy || (desktop.Paused && !desktop.ResumePending);
  $("stop").title = desktop.ResumePending ? "Cancel the pending resume."
    : desktop.Paused ? "The agent is already paused." : "Pause the agent: its input tools return an error until you resume it.";
  $("resume").disabled = busy || !desktop.Paused || desktop.ResumePending || desktop.TakingOver;
  $("resume").title = desktop.Paused ? "Let the agent use its input tools again." : "The agent is not paused.";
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
  box.hidden = !(request && canvas);
  if (!request) return;
  const target = [request.Target.Application, request.Target.Window, request.Target.Role,
    request.Target.Name, request.Domain].filter(Boolean);
  $("approval-label").textContent = [`${request.Tool}: ${request.Reason}`, ...target].join(", ");
  for (const button of ["approve", "edit-approval", "reject"]) $(button).disabled = busy;
  if (canvas) {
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
  PendingApproval: pendingApproval {
    Id: id Tool: tool Reason: reason Domain: domain X: x Y: y
    Target: target { Application: application Window: window Role: role Name: name }
    Bounds: bounds { X: x Y: y Width: width Height: height }
  }
`;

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
  busy = true;
  render();
  $("action-error").hidden = true;
  try {
    await graphql(`
      mutation($id: String!, $request: String!, $decision: ApprovalDecision!) {
        decideApproval(id: $id, requestId: $request, decision: $decision)
      }
    `, {id: desktop.Id, request: id, decision: {
      action: decision.Action.toUpperCase(), x: decision.X, y: decision.Y, text: decision.Text,
    }});
    $("approval-edit").hidden = true;
  } catch (error) {
    $("action-error").textContent = error.message;
    $("action-error").hidden = false;
  } finally {
    busy = false;
    await refresh();
  }
}

$("approve").addEventListener("click", () => decideApproval({Action: "approve"}));
$("reject").addEventListener("click", () => decideApproval({Action: "reject"}));
$("edit-approval").addEventListener("click", () => {
  const request = currentDesktop()?.PendingApproval;
  if (!request) return;
  const click = request.Tool === "click";
  $("approval-x-label").hidden = !click;
  $("approval-y-label").hidden = !click;
  $("approval-text-label").hidden = click;
  $("approval-x").disabled = !click;
  $("approval-y").disabled = !click;
  $("approval-x").value = request.X ?? "";
  $("approval-y").value = request.Y ?? "";
  $("approval-text").type = request.Reason.includes("password") ? "password" : "text";
  $("approval-edit").hidden = false;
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
  $("note-status").textContent = pending > 0
    ? `${pending} ${pending === 1 ? "note waits" : "notes wait"} for the agent's next tool call.`
    : "The agent reads a note once, in the result of its next tool call. Ctrl+Enter sends.";
}

async function sendNote() {
  const id = selectedId();
  const text = $("note-text");
  if (sending || text.value.trim() === "") return;
  sending = true;
  render();
  $("note-error").hidden = true;
  try {
    const {createNote: body} = await graphql(`
      mutation($id: String!, $text: String!) {
        createNote(id: $id, text: $text) { ${desktopFields} }
      }
    `, {id, text: text.value});
    desktops = desktops.map((d) => (d.Id === id ? body : d));
    if (shownDraft === id) text.value = "";
    drafts.delete(id);
  } catch (e) {
    $("note-error").textContent = `Could not send the note: ${e.message}`;
    $("note-error").hidden = false;
  } finally {
    sending = false;
    render();
  }
}

async function refresh() {
  try {
    const viewer = connection;
    const result = await graphql(`{ desktops { ${desktopFields} } }`);
    if (viewer !== connection || busy) return;
    desktops = result.desktops;
    loaded = true;
    render();
  } catch (e) {
    $("connection").textContent = `Cannot reach the dashboard server: ${e.message}`;
  }
}

async function act(action) {
  const id = selectedId();
  const viewer = connection;
  busy = true;
  render();
  $("action-error").hidden = true;
  try {
    const field = {
      pause: "pauseDesktop", resume: "resumeDesktop",
      "take-over": "takeOverDesktop", "give-back": "giveBackDesktop",
    }[action];
    const {desktop: body} = await graphql(`
      mutation($id: String!) { desktop: ${field}(id: $id) { ${desktopFields} } }
    `, {id});
    if (viewer !== connection) return;
    desktops = desktops.map((d) => (d.Id === id ? body : d));
  } catch (e) {
    $("action-error").textContent = `Could not ${action.replace("-", " ")}: ${e.message}`;
    $("action-error").hidden = false;
  } finally {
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
refresh();
setInterval(refresh, 1000);
