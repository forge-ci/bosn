import { element, link } from "./views";

interface LocalRun {
  local_id: string;
  status: string;
  workspace: string;
  actor: string;
  reason?: string | null;
  stages: { kind: string; state: string; reason?: string }[];
}

export function addControls(root: HTMLElement, run: LocalRun, job?: string): void {
  root.append(element("p", `${run.workspace} · ${run.actor}`));
  if (run.reason) root.append(element("p", run.reason));
  if (run.stages.length) {
    const stages = element("ul");
    for (const stage of run.stages)
      stages.append(element("li", [stage.kind, stage.state, stage.reason].filter(Boolean).join(" · ")));
    root.append(element("h2", "Setup"), stages);
  }

  const command = run.status === "completed" ? "retry" : "cancel";
  if (run.status === "cancelling" || (job !== undefined && command === "cancel")) return;
  const label = command === "retry" ? (job ? "Retry job" : "Retry run") : "Cancel run";
  const button = element("button", label);
  const notice = element("p");
  notice.setAttribute("role", "status");
  let armed = 0;
  button.addEventListener("click", () => {
    if (Date.now() > armed) {
      armed = Date.now() + 4000;
      button.textContent = `Confirm ${label.toLowerCase()}`;
      window.setTimeout(() => { if (!button.disabled) button.textContent = label; }, 4000);
      return;
    }
    button.disabled = true;
    void fetch(`/v1/runs/${encodeURIComponent(run.local_id)}/${command}`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      ...(command === "retry" ? { body: JSON.stringify(job ? { job } : {}) } : {}),
    }).then(async (response) => {
      const reply = await response.json() as { message?: string; run?: string };
      if (!response.ok) throw new Error(reply.message ?? `HTTP ${response.status}`);
      if (command === "retry" && reply.run) {
        location.assign(`/ci/runs/${encodeURIComponent(reply.run)}`);
      } else {
        notice.textContent = "Request accepted.";
      }
    }).catch((error: unknown) => {
      notice.textContent = String(error);
      button.disabled = false;
      button.textContent = label;
    });
  });
  root.append(button, notice);
}

export async function addConsoles(): Promise<void> {
  const panel = document.querySelector("#local-consoles");
  if (!panel) return;
  try {
    const response = await fetch("/v1/consoles");
    if (!response.ok) return;
    const servers = await response.json() as { id: string; name: string }[];
    for (const server of servers)
      panel.append(link(server.name, `/console/${encodeURIComponent(server.id)}`));
  } catch {
    // The run explorer can load independently of the console catalog.
  }
}
