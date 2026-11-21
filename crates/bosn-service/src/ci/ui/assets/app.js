// bosn ci dashboard: runs, the stage/job/step tree, step logs and runner
// management, live over one SSE subscription. Helpers (icons, `el`, `request`,
// `confirmButton`) come from /shared.js; writes are same-origin POSTs (the
// daemon checks Origin).
"use strict";

let selected = runFromPath();
let currentRun = null;
let detailRun = null;
let detailRequest = 0;
let stageRefresh = null;

function runFromPath() {
  const m = location.pathname.match(/^\/ci\/runs\/([0-9a-f-]{36})$/);
  return m ? m[1] : null;
}

// Status is shown by icon and word, never by colour alone.
function badge(word) {
  const w = word || "queued";
  return el("span", { class: `status ${w}` }, `${ICON[w] || "•"} ${w.replace("_", " ")}`);
}

async function api(path, body) {
  try {
    return await request(path, body);
  } catch (error) {
    if (error instanceof Unauthorized) {
      $("detail").replaceChildren(el("p", { class: "hint" }, "Session expired: run `bosn ui` for a new link."));
    }
    throw error;
  }
}

const post = (path, body) => api(path, body || {});

async function refreshList() {
  const list = await api("/v1/runs?limit=100");
  const r = list.runners;
  $("runners").textContent = runnersText(r);
  $("limit").placeholder = r.limit;
  $("runs").replaceChildren(...list.runs.map((run) => el("li", {},
    el("button", {
      type: "button",
      "aria-current": String(run.id === selected),
      onclick: () => select(run.id),
    },
      el("span", {}, badge(runWord(run)), " ", run.workflow.replace(".github/workflows/", "")),
      el("span", { class: "meta" }, `${run.sha.slice(0, 12)}${run.dirty ? " +dirty" : ""} · ${run.trigger}/${run.mode} · ${run.actor}`),
    ))));
}

function select(run) {
  if (stageRefresh) clearTimeout(stageRefresh);
  stageRefresh = null;
  selected = run;
  connectRun(run);
  history.replaceState(null, "", `/ci/runs/${run}`);
  refreshList().catch(() => {});
  showRun().catch((e) => $("detail").replaceChildren(el("p", { class: "hint" }, e.message)));
}

async function showRun() {
  if (!selected) return;
  const requestId = ++detailRequest;
  const run = await api(`/v1/runs/${selected}`);
  if (requestId !== detailRequest || run.id !== selected) return;
  currentRun = run;
  if (run.id === selected && run.state === "done") {
    runFinished = true;
    if (runSource) runSource.close();
    if (runRetry) clearTimeout(runRetry);
    runRetry = null;
  }
  const report = run.state === "done" ? await api(`/v1/runs/${selected}/report?tail=40`) : null;
  if (requestId !== detailRequest || run.id !== selected) return;
  const parts = [
    el("h2", { "data-key": "title" }, `Run ${run.id}`),
    el("p", { "data-key": "state" }, badge(runWord(run)), " ", `exit ${run.exit_code ?? "–"} · ${run.workflow} · ${run.sha}${run.dirty ? " +dirty" : ""}`),
    el("p", { class: "meta", "data-key": "meta" }, `${run.trigger}/${run.mode} · ${run.actor} · cleanup: ${run.cleanup || "–"}`),
    el("div", { class: "controls", "data-key": "controls" },
      run.state === "done"
        ? el("button", { type: "button", onclick: () => post(`/v1/runs/${run.id}/retry`).then((r) => select(r.run)) }, "Retry")
        : runWord(run) === "cancelling"
          ? el("span", {}, "Cancelling")
          : confirmButton("Cancel", () => post(`/v1/runs/${run.id}/cancel`), showRun),
    ),
  ];
  if (run.reason) parts.push(el("p", { class: "meta", "data-key": "reason" }, run.reason));
  if (run.stages && run.stages.length) {
    parts.push(el("section", { "data-key": "setup" }, el("h3", {}, "Setup"), el("ul", {}, ...run.stages.map((stage) =>
      el("li", {}, `${stage.kind.replaceAll("_", " ")}: ${stage.state.replaceAll("_", " ")} · ${stage.elapsed_ms == null ? "elapsed unavailable" : seconds(stage.elapsed_ms)} · outer limit ${stage.outer_limit_secs}s${stage.command_limit_secs == null ? "" : ` · command limit ${stage.command_limit_secs}s`}${stage.act2_operation_limit_secs == null ? "" : ` · act2 limit ${stage.act2_operation_limit_secs}s`}${stage.shorter_internal_limits_possible ? " · shorter internal limits possible" : ""}${stage.run_remaining_ms == null ? "" : ` · run budget at start ${seconds(stage.run_remaining_ms)}`}${stage.reason == null ? "" : ` · ${stage.reason.replaceAll("_", " ")}`}`)))));
  }
  if (report && report.first_failure) {
    const f = report.first_failure;
    parts.push(el("div", { class: "failure-box", "data-key": "failure" },
      el("strong", {}, `First failure: ${f.job} — ${f.step || "?"} (exit ${f.exit_code ?? "?"})`),
      el("pre", {}, f.tail.join("\n"))));
  }
  parts.push(el("h3", { "data-key": "jobs-title" }, "Jobs"), tree(run));
  parts.push(logDetails("Full log", "full", {}, run));
  if (detailRun !== run.id) {
    $("detail").replaceChildren(...parts);
    detailRun = run.id;
  } else reconcile($("detail"), parts);
  refreshOpenLogs($("detail"), run);
  scheduleStageRefresh(run);
}

// Resample a quiet live phase without emitting persisted progress events.
function scheduleStageRefresh(run) {
  if (stageRefresh) clearTimeout(stageRefresh);
  stageRefresh = null;
  if (run.id !== selected || run.state !== "running" || !run.stages?.some((stage) => stage.state === "running")) return;
  const id = run.id;
  stageRefresh = setTimeout(() => {
    stageRefresh = null;
    if (selected === id) showRun().catch(() => scheduleStageRefresh(run));
  }, 1000);
}

function refreshOpenLogs(root, run) {
  for (const details of root.querySelectorAll("details[data-log-key][open]")) {
    if (details.parentElement.closest("details:not([open])")) continue;
    loadLog(details.querySelector("pre.log"), JSON.parse(details.dataset.filter), run).catch(() => {});
  }
}

// Keep keyed live nodes mounted while updating their status and job structure.
function reconcile(parent, fresh) {
  const keyed = new Map([...parent.children].filter((n) => n.dataset.key)
    .map((n) => [n.dataset.key, n]));
  let position = parent.firstChild;
  for (const next of fresh) {
    const old = next.dataset?.key ? keyed.get(next.dataset.key) : position;
    const node = old && old.nodeType === next.nodeType && old.nodeName === next.nodeName
      ? patchNode(old, next) : next;
    if (node !== position) parent.insertBefore(node, position);
    position = node.nextSibling;
  }
  while (position) { const next = position.nextSibling; position.remove(); position = next; }
}

function patchNode(old, next) {
  if (old.nodeType === Node.TEXT_NODE) {
    if (old.textContent !== next.textContent) old.textContent = next.textContent;
    return old;
  }
  if (old.matches("pre.log")) return old;
  if (old.nodeName === "BUTTON") return next; // handlers can change with run state
  for (const name of old.getAttributeNames()) {
    if (name !== "open" && !next.hasAttribute(name)) old.removeAttribute(name);
  }
  for (const name of next.getAttributeNames()) {
    if (name !== "open" && old.getAttribute(name) !== next.getAttribute(name))
      old.setAttribute(name, next.getAttribute(name));
  }
  reconcile(old, [...next.childNodes]);
  return old;
}

// Expanded jobs, steps, and their log nodes survive live updates.
const opened = new Set();
const logState = new WeakMap();
const seen = new Set(); // rows already shown once: a failure opens itself only the first time
let openedRun = null;

function seconds(ms) {
  return ms == null ? "" : ms < 1000 ? `${ms} ms` : `${Math.round(ms / 1000)}s`;
}

function row(status, name, ms) {
  const w = status || "queued";
  return el("summary", {},
    el("span", { class: `icon ${w}`, title: w.replace("_", " ") }, ICON[w] || "•"),
    el("span", { class: "name" }, name),
    el("span", { class: "duration" }, seconds(ms)));
}

function jobHeader(job) {
  const w = job.conclusion || job.status || "queued";
  const took = seconds(job.duration_ms);
  return el("summary", { class: "job-header" },
    el("span", { class: `icon ${w}` }, ICON[w] || "•"),
    el("span", {},
      el("span", { class: "job-name" }, (job.name || job.job_id || job.key).trim()),
      el("span", { class: "meta" }, ` ${w.replace("_", " ")}${took ? ` in ${took}` : ""}`)));
}

const FAILED = new Set(["failure", "error", "timed_out"]);

function collapsible(key, summary, body, filter, failed) {
  const details = el("details", { "data-key": key }, summary, body);
  if (filter) {
    details.dataset.logKey = key;
    details.dataset.filter = JSON.stringify(filter);
  }
  if (failed && !seen.has(key)) opened.add(key);
  seen.add(key);
  details.addEventListener("toggle", () => {
    if (details.open) {
      opened.add(key);
      if (currentRun) {
        if (filter) loadLog(body, filter, currentRun).catch(() => {});
        else refreshOpenLogs(details, currentRun);
      }
    } else opened.delete(key);
  });
  if (opened.has(key)) details.open = true;
  return details;
}

function logDetails(title, key, filter, run) {
  const pre = el("pre", { class: "log" }, "");
  return el("div", { class: "full-log", "data-key": "full-log" },
    collapsible(key, el("summary", {}, el("strong", {}, title)), pre, filter));
}

function tree(run) {
  if (openedRun !== run.id) { opened.clear(); seen.clear(); openedRun = run.id; }
  const jobs = ((run.tree && run.tree.groups) || []).flatMap((group) => group.jobs);
  if (!jobs.length) return el("p", { class: "hint" }, "No jobs yet.");
  return el("div", { class: "jobs", "data-key": "jobs" }, ...jobs.map((job) => {
    const steps = job.sections.map((s) => {
      const key = `step ${job.key} ${s.stage}:${s.id}`;
      const name = s.stage === "Pre" || s.stage === "Post" ? `${s.stage} ${s.name}` : s.name;
      const pre = el("pre", { class: "log" }, "");
      const filter = { job: job.key, section: `${s.stage}:${s.id}` };
      return collapsible(key, row(s.conclusion || s.status, name, s.duration_ms), pre,
        filter, FAILED.has(s.conclusion));
    });
    const body = el("div", { class: "steps" },
      job.reason ? el("p", { class: "meta" }, job.reason) : "", ...steps);
    return el("section", { class: "job", "data-key": `section ${job.key}` },
      collapsible(`job ${job.key}`, jobHeader(job), body, null, FAILED.has(job.conclusion)));
  }));
}

// ANSI-BEGIN: terminal output to styled segments. A log line is replayed on
// one terminal row: SGR sets colour and attributes, CR returns to column 0 and
// later text overwrites, BS steps back, EL (CSI K) erases to the end. Every
// other control sequence and control character is dropped, never painted.
// Segments are {text, classes, color, background}; colours 0-15 are classes
// (themed in app.css), 256-colour and truecolour are rgb() strings.
function ansiSegments(text) {
  const ESC = "\u001b";
  const rgb = (r, g, b) => `rgb(${r},${g},${b})`;
  const xterm = (n) => {
    if (n < 232) {
      const level = (v) => (v ? 55 + v * 40 : 0);
      n -= 16;
      return rgb(level(Math.floor(n / 36)), level(Math.floor(n / 6) % 6), level(n % 6));
    }
    const v = 8 + (n - 232) * 10;
    return rgb(v, v, v);
  };
  let pen = { fg: null, bg: null, attrs: new Set() };
  const extended = (params, i) => {
    if (params[i + 1] === 5 && params[i + 2] >= 0 && params[i + 2] <= 255) {
      const n = params[i + 2];
      return { value: n < 16 ? n : xterm(n), next: i + 2 };
    }
    if (params[i + 1] === 2 && params.length > i + 4) {
      const [r, g, b] = params.slice(i + 2, i + 5).map((v) => Math.min(255, Math.max(0, v || 0)));
      return { value: rgb(r, g, b), next: i + 4 };
    }
    return { value: undefined, next: params.length };
  };
  const ATTR = { 1: "bold", 2: "dim", 3: "italic", 4: "underline", 7: "inverse", 9: "strike" };
  const CLEAR = { 22: ["bold", "dim"], 23: ["italic"], 24: ["underline"], 27: ["inverse"], 29: ["strike"] };
  const sgr = (raw) => {
    const params = raw === "" ? [0] : raw.split(/[;:]/).map((v) => (v === "" ? 0 : Number(v)));
    pen = { fg: pen.fg, bg: pen.bg, attrs: new Set(pen.attrs) };
    for (let i = 0; i < params.length; i++) {
      const p = params[i];
      if (p === 0) pen = { fg: null, bg: null, attrs: new Set() };
      else if (ATTR[p]) pen.attrs.add(ATTR[p]);
      else if (CLEAR[p]) CLEAR[p].forEach((a) => pen.attrs.delete(a));
      else if (p >= 30 && p <= 37) pen.fg = p - 30;
      else if (p >= 90 && p <= 97) pen.fg = p - 82;
      else if (p >= 40 && p <= 47) pen.bg = p - 40;
      else if (p >= 100 && p <= 107) pen.bg = p - 92;
      else if (p === 39) pen.fg = null;
      else if (p === 49) pen.bg = null;
      else if (p === 38 || p === 48) {
        const { value, next } = extended(params, i);
        if (value !== undefined) pen[p === 38 ? "fg" : "bg"] = value;
        i = next;
      }
    }
  };
  const cells = [];
  let col = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (ch === ESC) {
      const kind = text[i + 1];
      if (kind === "[") {
        let j = i + 2;
        while (j < text.length && !(text.charCodeAt(j) >= 0x40 && text.charCodeAt(j) <= 0x7e)) j++;
        if (j >= text.length) break;
        const params = text.slice(i + 2, j);
        if (text[j] === "m" && /^[\d;:]*$/.test(params)) sgr(params);
        else if (text[j] === "K" && (params === "" || params === "0")) cells.length = Math.min(cells.length, col);
        i = j;
      } else if (kind === "]" || kind === "P" || kind === "_" || kind === "^") {
        let j = i + 2;
        while (j < text.length && text[j] !== "\u0007" && !(text[j] === ESC && text[j + 1] === "\\")) j++;
        i = text[j] === ESC ? j + 1 : j;
      } else if (kind === "(" || kind === ")" || kind === "*" || kind === "+" || kind === "#") {
        i += 2;
      } else {
        i += 1;
      }
    } else if (ch === "\r") {
      col = 0;
    } else if (ch === "\b") {
      col = Math.max(0, col - 1);
    } else if (ch === "\t" || ch >= " " && ch !== "\u007f" && !(ch >= "\u0080" && ch <= "\u009f")) {
      while (cells.length < col) cells.push({ ch: " ", pen });
      cells[col++] = { ch, pen };
    }
  }
  const segments = [];
  for (const cell of cells) {
    const last = segments[segments.length - 1];
    if (last && last.pen === cell.pen) { last.text += cell.ch; continue; }
    segments.push({ text: cell.ch, pen: cell.pen });
  }
  const ORDER = ["bold", "dim", "italic", "underline", "strike", "inverse"];
  return segments.map(({ text: t, pen: p }) => {
    const classes = ORDER.filter((a) => p.attrs.has(a)).map((a) => `ansi-${a}`);
    if (typeof p.fg === "number") classes.push(`ansi-fg-${p.fg}`);
    if (typeof p.bg === "number") classes.push(`ansi-bg-${p.bg}`);
    return {
      text: t, classes,
      color: typeof p.fg === "string" ? p.fg : null,
      background: typeof p.bg === "string" ? p.bg : null,
    };
  });
}
// ANSI-END

// One rendered log line. Styles go through the CSSOM, which the page's CSP
// allows, never through a style attribute; text only through text nodes.
function logLine(stream, text) {
  const line = el("span", { class: `log-line ${stream}` });
  for (const seg of ansiSegments(text.replace(/\r?\n$/, ""))) {
    if (!seg.classes.length && !seg.color && !seg.background) { line.append(seg.text); continue; }
    const span = el("span", { class: seg.classes.join(" ") }, seg.text);
    if (seg.color) span.style.color = seg.color;
    if (seg.background) span.style.backgroundColor = seg.background;
    line.append(span);
  }
  return line;
}

// Cursor-paged log. Retain rendered lines and ask only for records after the
// last cursor. The reader's position is unchanged unless they were following.
async function loadLog(pre, filter, run) {
  if (!pre || !pre.isConnected || selected !== run.id) return;
  let state = logState.get(pre);
  if (!state) {
    state = { since: 0, polled: false, placeholder: false, done: false, pending: false, loading: false };
    logState.set(pre, state);
  }
  if (state.done) return;
  if (state.polled && typeof run.log_records === "number" && state.since >= run.log_records) {
    if (run.state === "done") state.done = true;
    return;
  }
  if (state.loading) { state.pending = true; return; }
  state.loading = true;
  try {
    do {
      state.pending = false;
      let more;
      do {
        const before = state.since;
        const q = new URLSearchParams({ since_seq: before, limit: 1000, ...filter });
        const logs = await api(`/v1/runs/${run.id}/logs?${q}`);
        if (!pre.isConnected || selected !== run.id) return;
        const atBottom = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 24;
        if (logs.records.length && state.placeholder) {
          pre.replaceChildren();
          state.placeholder = false;
        }
        const lines = document.createDocumentFragment();
        for (const record of logs.records) {
          const stream = record.stream === "stderr" ? "stderr" : record.stream === "stdout" ? "stdout" : "bosn";
          lines.append(logLine(stream, record.text));
        }
        pre.append(lines);
        if (atBottom) pre.scrollTop = pre.scrollHeight;
        state.since = logs.next_seq;
        state.polled = true;
        more = logs.more && state.since > before;
      } while (more);
      if (!pre.childNodes.length) {
        pre.append(el("span", { class: "log-line bosn" }, "No output."));
        state.placeholder = true;
      }
      state.done = run.state === "done" && !state.pending;
    } while (state.pending);
  } finally { state.loading = false; }
}

// Live feed: debounce refreshes; a resync refetches everything.
let pending = null;
function schedule() {
  if (pending) return;
  pending = setTimeout(() => {
    pending = null;
    refreshList().catch(() => {});
    if (selected) showRun().catch(() => {});
  }, 400);
}
function connect() {
  if (selected && !runFinished) return;
  if (runSource) runSource.close();
  const source = new EventSource("/v1/events");
  runSource = source;
  source.onmessage = (message) => {
    const event = JSON.parse(message.data);
    if (event.type === "resync" || !selected || event.run === selected) schedule();
    else refreshList().catch(() => {});
  };
  source.onerror = () => { source.close(); setTimeout(connect, 2000); };
}

// A selected run replays saved status changes after a dropped connection.
let runSource = null;
let runCursor = 0;
let runRetry = null;
let runFinished = false;
function connectRun(run) {
  if (runSource) runSource.close();
  if (runRetry) clearTimeout(runRetry);
  runRetry = null;
  runCursor = 0;
  runFinished = false;
  openRunSource(run);
}
function openRunSource(run) {
  if (selected !== run || runFinished) return;
  const source = new EventSource(`/v1/runs/${run}/events?from_seq=${runCursor}`);
  runSource = source;
  const receive = (message) => {
    if (runSource !== source || selected !== run) { source.close(); return; }
    const event = JSON.parse(message.data);
    runCursor = event.seq;
    schedule();
    if (message.type === "status" && event.state === "done") {
      runFinished = true;
      source.close();
      connect();
    }
  };
  for (const kind of ["status", "stdout", "stderr", "bosn"]) source.addEventListener(kind, receive);
  source.onerror = async () => {
    if (runSource !== source) return;
    source.close();
    if (selected !== run || runFinished) return;
    try {
      const snapshot = await api(`/v1/runs/${run}`);
      if (runSource !== source || selected !== run) return;
      if (snapshot.state === "done") {
        runFinished = true;
        schedule();
        connect();
        return;
      }
    } catch (_) { /* Retry after transient network errors. */ }
    if (runSource === source && selected === run && !runFinished) {
      runRetry = setTimeout(() => { runRetry = null; openRunSource(run); }, 2000);
    }
  };
}

$("drain").addEventListener("click", () => post("/v1/runners", { action: "drain" }).then(refreshList));
$("resume").addEventListener("click", () => post("/v1/runners", { action: "resume" }).then(refreshList));
$("set-limit").addEventListener("click", () => {
  const limit = Number($("limit").value);
  if (limit >= 1) post("/v1/runners", { action: "set_limit", limit }).then(refreshList);
});

const showCache = (reply) => { $("cache").textContent = cacheText(reply.cache); };
$("measure-cache").addEventListener("click", () => post("/v1/runners", { action: "cache_usage" }).then(showCache));
$("prune-slot").replaceChildren(confirmButton("Prune runs older than 7 days",
  () => post("/v1/runners", { action: "prune_cache", older_than_secs: WEEK_SECS }), refreshList));
$("clear-cache-slot").replaceChildren(confirmButton("Clear cache",
  () => post("/v1/runners", { action: "clear_cache" }), showCache));

refreshList().then(() => selected && showRun()).catch(() => {});
if (selected) connectRun(selected);
connect();
