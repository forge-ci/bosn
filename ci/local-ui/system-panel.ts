import type {
  Capacity, Chart, ContainerDetail, Host, Metric, Metrics, Run, Runners, Sample, Series, SystemReply,
} from "./system-types";

const ICON: Record<string, string> = {
  success: "✓", failure: "✗", error: "✗", timed_out: "⏱", cancelled: "⊘",
  skipped: "↷", unsupported: "⚠", remote_only: "☁", incomplete: "⚠", refused: "⚠",
  in_progress: "●", running: "●", cancelling: "◌", queued: "○", completed: "✓", done: "✓",
};

function $<T extends HTMLElement = HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) throw new Error(`Missing system element: ${id}`);
  return node as T;
}

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K, attrs: Record<string, string | ((event: KeyboardEvent) => void)> = {},
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (typeof value === "string") node.setAttribute(key, value);
    else node.addEventListener(key.slice(2), value as EventListener);
  }
  node.append(...children);
  return node;
}

class Unauthorized extends Error {}

async function request<T>(path: string): Promise<T> {
  const response = await fetch(path);
  if (response.status === 401) throw new Unauthorized("session expired");
  if (!response.ok) throw new Error(`Request failed (HTTP ${response.status})`);
  return await response.json() as T;
}

function runWord(run: Run): string {
  return run.conclusion ?? (run.state === "running" && run.cancel_requested_at != null ? "cancelling" : run.state);
}

function humanBytes(bytes: number): string {
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${unit === 0 ? bytes : bytes.toFixed(1)} ${units[unit]}`;
}

function runnersText(runners: Runners): string {
  return `${runners.running} running · ${runners.queued} queued · limit ${runners.limit}${runners.drained ? " · drained" : ""}`;
}

const RANGES = { hour: 3600000, day: 86400000, week: 604800000, month: 2678400000 } as const;
type Range = keyof typeof RANGES;
type Mode = "avg" | "max";
const preference = <T extends string>(key: string, choices: readonly T[], fallback: T): T => {
  try { const value = localStorage.getItem(key); return choices.find((choice) => choice === value) ?? fallback; }
  catch { return fallback; }
};
let range = preference("system-range", Object.keys(RANGES) as Range[], "hour");
let mode = preference<Mode>("system-mode", ["avg", "max"], "avg");
let refreshTimer: number | undefined;
let refreshGeneration = 0;
let updatedAt: Date | null = null;
let lastSystem: SystemReply | null = null;
const SVG = "http://www.w3.org/2000/svg";
const GIB = 1024 ** 3;
const VIEW = { w: 620, h: 190, left: 60, right: 8, top: 8, bottom: 22 };
let workspace: string | null = null; // tree selection: null means the whole node
let lastRuns: Run[] = [];
let lastRunners: Runners | null = null;
let lastCapacity: Capacity | null = null; // /v1/runners: the CI engine's limits, or why there are none
let lastHost: Host | null = null;
let selected: string | null = null; // the container whose details are open, by id

function svg<K extends keyof SVGElementTagNameMap>(tag: K, attrs: Record<string, string | number> = {}) {
  const node = document.createElementNS(SVG, tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, String(v));
  return node;
}

const clock = (ms: number) => new Date(ms).toLocaleString([], {
  ...(range === "hour" ? {} : { month: "short", day: "numeric" }), hour: "2-digit", minute: "2-digit",
});
const stamp = (secs?: Metric) => (secs == null ? "–" : new Date(secs * 1000).toLocaleString([], {
  month: "short", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
}));
const known = <T>(value: T | null | undefined, show: (value: T) => string) => (value == null ? "unavailable" : show(value));

function uptime(secs: number) {
  const d = Math.floor(secs / 86400);
  const h = Math.floor(secs / 3600) % 24;
  const m = Math.floor(secs / 60) % 60;
  return `${d} days ${String(h).padStart(2, "0")}:${String(m).padStart(2, "0")}`;
}

// The smallest 1/2/5 step that gives at most four intervals up to `max`.
function niceStep(max: number) {
  const magnitude = 10 ** Math.floor(Math.log10(max / 4));
  return [1, 2, 5, 10].map((m) => m * magnitude).find((s) => max / s <= 4) ?? magnitude;
}

function chart(id: string, spec: Chart, samples: Sample[]) {
  // Draw at the panel's real width so text is never stretched.
  VIEW.w = Math.max(280, $(id).clientWidth - 26);
  const series = spec.series.map((s) => ({ ...s, points: samples.filter((p) => s.value(p) != null) }));
  const head = el("div", { class: "chart-head" }, el("h2", {}, spec.title));
  if (series.length > 1) {
    head.append(el("div", { class: "legend" }, ...series.map((s) => el("span", {},
      el("span", { class: `swatch ${s.cls}` }), s.name))));
  }
  if (!series.some((s) => s.points.length > 1)) {
    // CPU needs two readings for its first point, so one early point or none is not yet a verdict.
    const reported = series.some((s) => s.points.length > 0) || samples.filter((p) => Object.values(p).some((v, i) => i > 0 && v != null)).length < 3;
    $(id).replaceChildren(head, el("p", { class: "empty" }, reported ? "Collecting samples…" : "Not reported on this platform."));
    return;
  }
  const t0 = samples[samples.length - 1].at_ms - RANGES[range];
  const t1 = samples[samples.length - 1].at_ms;
  const peak = Math.max(spec.min, ...series.flatMap((s) => s.points.map((point) => s.value(point) ?? 0)));
  const step = niceStep(spec.max ?? peak * 1.05);
  const top = spec.max ?? Math.ceil(peak * 1.05 / step) * step;
  const x = (t: number) => VIEW.left + (t - t0) / Math.max(1, t1 - t0) * (VIEW.w - VIEW.left - VIEW.right);
  const y = (v: number) => VIEW.h - VIEW.bottom - v / top * (VIEW.h - VIEW.top - VIEW.bottom);
  const root = svg("svg", {
    class: "chart", viewBox: `0 0 ${VIEW.w} ${VIEW.h}`,
    role: "img", "aria-label": `${spec.title}, last ${range}, ${mode === "avg" ? "average" : "maximum"}`,
  });
  for (let v = 0; v <= top + step / 1000; v += step) {
    root.append(svg("line", { class: "gridline", x1: VIEW.left, x2: VIEW.w - VIEW.right, y1: y(v), y2: y(v) }));
    const label = svg("text", { x: VIEW.left - 6, y: y(v) + 4, "text-anchor": "end" });
    label.textContent = spec.axis(v);
    root.append(label);
  }
  for (const f of [0, 0.5, 1]) {
    const label = svg("text", { x: VIEW.left + f * (VIEW.w - VIEW.left - VIEW.right), y: VIEW.h - 6, "text-anchor": ["start", "middle", "end"][f * 2] });
    label.textContent = clock(t0 + f * (t1 - t0));
    root.append(label);
  }
  for (const s of series) {
    if (s.points.length < 2) continue;
    // Each null bucket or null metric starts a new segment: never bridge downtime.
    const segments = [];
    let segment: Sample[] = [];
    for (const point of samples) {
      if (s.value(point) == null) {
        if (segment.length) segments.push(segment);
        segment = [];
      } else segment.push(point);
    }
    if (segment.length) segments.push(segment);
    for (const points of segments) {
      const coords = points.map((p) => `${x(p.at_ms).toFixed(1)},${y(s.value(p) ?? 0).toFixed(1)}`);
      const base = y(0).toFixed(1);
      const area = `M${x(points[0].at_ms).toFixed(1)},${base}L${coords.join("L")}L${x(points[points.length - 1].at_ms).toFixed(1)},${base}Z`;
      root.append(svg("path", { class: `area ${s.cls}`, d: area }), svg("path", { class: `line ${s.cls}`, d: `M${coords.join("L")}` }));
    }
  }
  const cross = svg("line", { class: "cross", y1: VIEW.top, y2: VIEW.h - VIEW.bottom, visibility: "hidden" });
  root.append(cross);
  const tip = $("tip");
  root.addEventListener("pointermove", (event) => {
    const box = root.getBoundingClientRect();
    const at = t0 + ((event.clientX - box.left) / box.width * VIEW.w - VIEW.left) / (VIEW.w - VIEW.left - VIEW.right) * (t1 - t0);
    const near = samples.reduce((a, b) => (Math.abs(b.at_ms - at) < Math.abs(a.at_ms - at) ? b : a));
    cross.setAttribute("x1", String(x(near.at_ms)));
    cross.setAttribute("x2", String(x(near.at_ms)));
    cross.setAttribute("visibility", "visible");
    tip.textContent = [new Date(near.at_ms).toLocaleTimeString(),
      ...series.map((s) => `${s.name}: ${known(s.value(near), spec.show)}`)].join("\n");
    tip.hidden = false;
    tip.style.left = `${Math.min(event.clientX + 12, innerWidth - tip.offsetWidth - 8)}px`;
    tip.style.top = `${event.clientY + 12}px`;
  });
  root.addEventListener("pointerleave", () => {
    tip.hidden = true;
    cross.setAttribute("visibility", "hidden");
  });
  $(id).replaceChildren(head, root);
}

function meter(label: string, value: string, fraction: Metric) {
  const fill = el("span", { class: "bar-fill" });
  fill.style.width = `${Math.min(100, (fraction ?? 0) * 100).toFixed(1)}%`;
  return el("div", { class: "meter" }, el("span", {}, label), el("span", { class: "meter-value" }, value), el("span", { class: "bar" }, fill));
}

function usage(used?: Metric, total?: Metric): [string, Metric] {
  if (total === 0) return ["none configured", null];
  if (used == null || !total) return ["unavailable", null];
  return [`${(used / total * 100).toFixed(2)}% (${humanBytes(used)} of ${humanBytes(total)})`, used / total];
}

function engineText(reply: Capacity | null) {
  if (!reply) return "–";
  const engine = reply.engine_capacity;
  if (!engine) return `unavailable: ${reply.engine_capacity_error || "no reason reported"}`;
  const memory = (engine.memory_bytes / GIB).toFixed(0);
  return `${engine.running ? "running" : "next"}: ${engine.cpus} CPUs, ${memory} GiB`;
}

function renderStatus(host: Host, sample?: Sample) {
  const cpu = sample?.cpu_percent;
  $("title").textContent = `Node '${host.hostname || "local"}'`;
  $("status-title").textContent = `${host.hostname || "local"} (Uptime: ${known(host.uptime_secs, uptime)})`;
  $("status").replaceChildren(
    meter("CPU usage", cpu == null ? "collecting…" : `${cpu.toFixed(2)}% of ${host.logical_cpus} CPUs`, cpu == null ? null : cpu / 100),
    meter("RAM usage", ...usage(sample?.mem_used_bytes, host.mem_total_bytes)),
    meter("Disk space", ...usage(sample?.disk_used_bytes, host.disk_total_bytes)),
    meter("Swap usage", ...usage(sample?.swap_used_bytes, host.swap_total_bytes)),
  );
  const r = lastRunners;
  $("facts").replaceChildren(...[
    ["Load average", known(host.load, (l) => l.join(", "))],
    ["IO delay", known(sample?.io_delay_percent, (v) => `${v.toFixed(2)}%`)],
    ["CPU(s)", `${host.logical_cpus} x ${host.cpu_model || "unknown"}`],
    ["Kernel", host.kernel || "unavailable"],
    ["Disk measured at", host.disk_path],
    ["CI runners", r ? runnersText(r) : "–"],
    ["CI engine", engineText(lastCapacity)],
    ["Other containers", known(host.other_running_containers, (n) => `${n} running outside bosn`)],
  ].flatMap(([k, v]) => [el("dt", {}, k), el("dd", {}, v)]));
}

function renderCharts(host: Host, samples: Sample[]) {
  // Replacing a hovered chart removes it without a pointerleave.
  $("tip").hidden = true;
  const percent = (v: number) => `${v.toFixed(2)}%`;
  const gib = (v: number) => (v >= 1024 ? `${+(v / 1024).toFixed(1)} TiB` : `${+v.toFixed(1)} GiB`);
  const inGib = (field: keyof Metrics) => (p: Sample) => {
    const value = p[field];
    return value == null ? null : value / GIB;
  };
  const single = (name: string, value: Series["value"]) => [{ name, cls: "s1", value }];
  chart("chart-cpu", {
    title: "CPU usage", min: 1, max: 100, axis: (v) => `${v}%`, show: percent,
    series: [{ name: "CPU usage", cls: "s1", value: (p) => p.cpu_percent }, { name: "IO delay", cls: "s2", value: (p) => p.io_delay_percent }],
  }, samples);
  chart("chart-load", {
    title: "Server load", min: 1, axis: (v) => `${+v.toFixed(2)}`, show: (v) => v.toFixed(2),
    series: single("1-minute load", (p) => p.load1),
  }, samples);
  chart("chart-memory", {
    title: "Memory usage", min: 1, max: host.mem_total_bytes ? host.mem_total_bytes / GIB : undefined, axis: gib, show: (v) => `${v.toFixed(2)} GiB`,
    series: single("Used", inGib("mem_used_bytes")),
  }, samples);
  chart("chart-disk", {
    title: "Disk usage", min: 1, max: host.disk_total_bytes ? host.disk_total_bytes / GIB : undefined, axis: gib, show: (v) => `${v.toFixed(2)} GiB`,
    series: single("Used", inGib("disk_used_bytes")),
  }, samples);
}

function treeButton(label: string, depth: number, count: Metric, value: string | null) {
  return el("li", {}, el("button", {
    type: "button", class: `depth-${depth}`, "aria-current": String(workspace === value),
    onclick: () => { workspace = value; renderTree(); renderTasks(); },
  }, el("span", { class: "label", title: label }, label), count == null ? "" : el("span", { class: "meta" }, String(count))));
}

function renderTree() {
  const counts = new Map<string, number>();
  for (const run of lastRuns) counts.set(run.workspace, (counts.get(run.workspace) || 0) + 1);
  const shortName = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() || path;
  $("tree").replaceChildren(
    treeButton(lastHost?.hostname || "local", 0, null, null),
    el("li", { class: "section" }, "Workspaces"),
    ...[...counts].sort(([a], [b]) => a.localeCompare(b)).map(([path, count]) => {
      const item = treeButton(shortName(path), 1, count, path);
      const name = item.querySelector<HTMLElement>(".label");
      if (name) name.title = path;
      return item;
    }),
    el("li", { class: "section" }, "Containers"),
    ...(lastHost?.containers || []).map((c) => el("li", { class: "guest" },
      el("button", { type: "button", "aria-current": String(selected === c.id), onclick: () => selectContainer(c.id) },
        el("span", { class: c.state, "aria-label": c.state }, CONTAINER_ICON[c.state] || "•"),
        el("span", { class: "label", title: c.name }, c.name)))),
  );
}

const CONTAINER_ICON: Record<string, string> = { running: "●", paused: "◌", restarting: "◌", created: "○", exited: "○", dead: "✗" };

function renderContainers() {
  if (!lastHost?.containers) {
    $("containers").replaceChildren(el("tr", {}, el("td", { colspan: "4", class: "meta" }, "Docker unavailable.")));
    return;
  }
  const rows = lastHost.containers.map((c) => el("tr", {
    class: "container-row", tabindex: "0", "aria-selected": String(selected === c.id),
    onclick: () => selectContainer(c.id),
    onkeydown: (event) => { if (event.key === "Enter") selectContainer(c.id); },
  },
    el("td", { title: c.id }, c.name),
    el("td", {}, c.kind || "–"),
    el("td", { title: c.image }, c.image),
    el("td", { class: c.state }, `${CONTAINER_ICON[c.state] || "•"} ${c.status}`)));
  $("containers").replaceChildren(...(rows.length ? rows : [el("tr", {}, el("td", { colspan: "4", class: "meta" }, "No Bosn containers."))]));
}

function selectContainer(id: string | null) {
  selected = id;
  renderTree();
  renderContainers();
  renderDetail();
}

// Asks Docker only while a container is selected: the sampler never pays for this.
let detailShown: string | null = null; // whose facts the panel holds
let detailCall = 0; // only the newest request may draw

async function renderDetail() {
  const id = selected;
  const container = lastHost?.containers?.find((c) => c.id === id);
  $("detail").hidden = !container;
  if (!container || !id) {
    detailShown = null;
    return;
  }
  $("detail-title").textContent = container.name;
  const facts = (detail: ContainerDetail | null) => [
    ["Status", container.status], ["Image", container.image], ["Stack", container.kind || "–"], ["ID", container.id],
    ...(detail?.stats ? [["CPU", detail.stats.cpu], ["Memory", `${detail.stats.memory} (${detail.stats.memory_percent})`], ["Processes", detail.stats.pids]] : []),
  ].flatMap(([term, value]) => [el("dt", {}, term), el("dd", {}, value)]);
  // Docker can take seconds: until it answers, show only what the listing knows.
  if (detailShown !== id) {
    detailShown = id;
    $("detail-facts").replaceChildren(...facts(null));
    $("detail-labels").replaceChildren();
  }
  const call = ++detailCall;
  try {
    const detail = await request<ContainerDetail>(`/v1/system/containers/${id}`);
    if (call !== detailCall) return;
    $("detail-facts").replaceChildren(...facts(detail));
    $("detail-labels").replaceChildren(...detail.labels.map((label) => el("li", {}, label)));
  } catch (error) {
    if (call !== detailCall) return;
    $("detail-facts").replaceChildren(...facts(null), el("dt", {}, "Details"), el("dd", {}, errorMessage(error)));
    $("detail-labels").replaceChildren();
  }
}

function renderTasks() {
  const runs = lastRuns.filter((run) => workspace === null || run.workspace === workspace);
  const rows = runs.map((run) => {
    const word = runWord(run);
    const failed = ["failure", "error", "timed_out"].includes(word);
    return el("tr", {
      class: `task-row${failed ? " failed" : ""}`, tabindex: "0",
      onclick: () => { location.href = `/ci/runs/${run.id}`; },
      onkeydown: (event) => { if (event.key === "Enter") location.href = `/ci/runs/${run.id}`; },
    },
      el("td", {}, stamp(run.started_at ?? run.created_at)),
      el("td", {}, stamp(run.finished_at)),
      el("td", { title: run.workspace }, run.workspace),
      el("td", { title: run.workflow }, run.workflow.replace(".github/workflows/", "")),
      el("td", {}, run.actor),
      el("td", { class: word }, `${ICON[word] || "•"} ${word.replace("_", " ")}`));
  });
  $("tasks").replaceChildren(...(rows.length ? rows : [el("tr", {}, el("td", { colspan: "6", class: "meta" }, "No CI runs."))]));
}

async function refresh() {
  clearTimeout(refreshTimer);
  const requestedRange = range;
  const generation = ++refreshGeneration;
  try {
    const [system, list, capacity] = await Promise.all([
      request<SystemReply>(`/v1/system?range=${requestedRange}`),
      request<{ runs: Run[]; runners: Runners }>("/v1/runs?limit=100"),
      // A failure here is one line of the page, not the whole refresh.
      request<Capacity>("/v1/runners").catch((error) => ({ engine_capacity_error: errorMessage(error) })),
    ]);
    if (generation !== refreshGeneration) return;
    lastSystem = system;
    lastCapacity = capacity;
    lastHost = system.host;
    lastRuns = list.runs;
    lastRunners = list.runners;
    renderStatus(system.host, system.latest);
    renderCharts(system.host, system.samples.map((p) => ({ at_ms: p.at_ms, ...p[mode] })));
    renderTree();
    renderTasks();
    renderContainers();
    renderDetail();
    updatedAt = new Date();
    updateLive();
  } catch (error) {
    if (generation !== refreshGeneration) return;
    $("live").textContent = error instanceof Unauthorized
      ? "Session expired: run `bosn ui --path /system` for a new link."
      : `Update failed: ${errorMessage(error)}`;
  } finally {
    if (generation === refreshGeneration) refreshTimer = setTimeout(refresh, range === "hour" ? 10000 : 60000);
  }
}

$("detail-close").onclick = () => selectContainer(null);
function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function updateLive() {
  if (lastSystem && updatedAt) $("live").textContent = `Updated ${updatedAt.toLocaleTimeString()} · last ${range}, ${mode === "avg" ? "average" : "maximum"}, ${lastSystem.interval_secs} s samples`;
}

function controls() {
  for (const button of document.querySelectorAll<HTMLElement>("[data-range]")) button.setAttribute("aria-pressed", String(button.dataset.range === range));
  for (const button of document.querySelectorAll<HTMLElement>("[data-mode]")) button.setAttribute("aria-pressed", String(button.dataset.mode === mode));
}
for (const button of document.querySelectorAll<HTMLElement>("[data-range], [data-mode]")) {
  button.onclick = () => {
    if (button.dataset.range && Object.hasOwn(RANGES, button.dataset.range)) range = button.dataset.range as Range;
    if (button.dataset.mode === "avg" || button.dataset.mode === "max") mode = button.dataset.mode;
    try { localStorage.setItem("system-range", range); localStorage.setItem("system-mode", mode); } catch { /* Storage may be disabled. */ }
    controls();
    if (button.dataset.mode && lastSystem?.range === range) {
      renderCharts(lastSystem.host, lastSystem.samples.map((p) => ({ at_ms: p.at_ms, ...p[mode] })));
      updateLive();
    } else refresh();
  };
}
controls();
refresh();
