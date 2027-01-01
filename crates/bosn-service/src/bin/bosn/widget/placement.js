// KDE Wayland owns window placement. Use the bubble's own monitor and usable
// area, so panels/docks and negative monitor origins are respected.
function isStatusWindow(window) {
    return window.resourceClass === "dev.bosn.widget" &&
        (window.caption === "bosn bubble" || window.caption === "bosn panel");
}
function placeBubble(window) {
    if (!isStatusWindow(window)) return true;
    const area = workspace.clientArea(KWin.MaximizeArea, window);
    const geometry = window.frameGeometry;
    const margin = 24;
    window.keepAbove = true;
    window.skipTaskbar = true;
    window.skipPager = true;
    window.skipSwitcher = true;
    const expected = {
        x: Math.max(area.x, area.x + area.width - geometry.width - margin),
        y: Math.max(area.y, area.y + area.height - geometry.height - margin),
        width: geometry.width,
        height: geometry.height
    };
    window.frameGeometry = expected;
    // KWin may apply geometry after the setter returns: report the readback
    // and let the on-demand probe's single-shot retry decide whether a
    // mismatch persists.
    const actual = window.frameGeometry;
    return actual.x === expected.x && actual.y === expected.y &&
        actual.width === expected.width && actual.height === expected.height;
    // Never activate the bubble: the panel/full view alone accept user focus.
}

function placeAll() {
    let applied = true;
    workspace.windowList().forEach(function (window) {
        if (!placeBubble(window)) applied = false;
    });
    return applied;
}
function connectIfAvailable(signal, callback) {
    if (signal) signal.connect(callback);
}
function watch(window) {
    placeBubble(window);
    if (window.dock) {
        // Panel resizing, moving, appearing or hiding changes usable geometry.
        window.frameGeometryChanged.connect(placeAll);
        connectIfAvailable(window.windowShown, placeAll);
        connectIfAvailable(window.windowHidden, placeAll);
    } else if (isStatusWindow(window)) {
        window.outputChanged.connect(function () { placeBubble(window); });
        connectIfAvailable(window.windowShown, function () { placeBubble(window); });
    }
    placeAll();
}
workspace.windowList().forEach(watch);
workspace.windowAdded.connect(watch);
workspace.windowRemoved.connect(placeAll);
workspace.screensChanged.connect(placeAll);
workspace.virtualScreenGeometryChanged.connect(placeAll);

// On-demand readiness probe (#940): never run a background timer or mutate
// KWin's script registry while idle. Only when bosn-widget invokes the probe
// action do we re-apply placement and flip the synthetic marker once to prove
// live execution and geometry readback (#484, #692). Never run the marker: it
// is an empty, compositor-owned script object used only for readiness.
const marker = "bosn-widget-corner-ready-v1";
const probeAction = "bosn-widget-corner-probe-v1";
const pendingWarnMs = 2000;
let pulsePending = false;
let pulseStartedAtMs = 0;
let pendingReported = false;
let retryPending = false;
// A failure withholds marker transitions and backs off in wall-clock time,
// doubling from 500 ms up to 60 s, without disabling readiness for the
// session: a transient compositor rejection heals on the first probe after
// cooldown (#692). One diagnostic per transition into failure, one on recovery.
const baseHoldMs = 500;
const maxHoldMs = 60000;
let failures = 0;
let failedAtMs = 0;
let holdMs = 0;
let failing = false;
// Single-shot grace timer started only when an active probe sees a first
// geometry readback mismatch (asynchronous placement). Inactive while idle.
const retry = new QTimer();
retry.interval = 100;
retry.singleShot = true;
function reportReadiness(reason) {
    console.warn("bosn-widget-corner readiness: " + reason + "; run bosn widget install to reload the owned placement script");
}
function failReadiness(reason) {
    if (!failing) reportReadiness(reason);
    failing = true;
    pulsePending = false;
    pendingReported = false;
    failedAtMs = Date.now();
    holdMs = Math.min(maxHoldMs, baseHoldMs * Math.pow(2, failures));
    failures++;
}
function recovered() {
    if (failing) console.warn("bosn-widget-corner readiness: recovered");
    failing = false;
    failures = 0;
    failedAtMs = 0;
    holdMs = 0;
}
function pulseMarker() {
    pulsePending = true;
    pulseStartedAtMs = Date.now();
    pendingReported = false;
    // Script restarts can leave the empty marker loaded. Query compositor state
    // each time; a local toggle also races KWin's deferred script destruction.
    callDBus("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "isScriptLoaded", marker, function (present) {
        if (typeof present !== "boolean") { failReadiness("invalid marker query reply"); return; }
        function complete(result) {
            const accepted = present ? result === true : typeof result === "number" && result >= 0;
            if (!accepted) { failReadiness(present ? "marker removal rejected" : "marker creation rejected"); return; }
            pulsePending = false;
            pendingReported = false;
            recovered();
        }
        if (present) {
            callDBus("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "unloadScript", marker, complete);
        } else {
            callDBus("org.kde.KWin", "/Scripting", "org.kde.kwin.Scripting", "loadScript", "/dev/null", marker, complete);
        }
    });
}
function verifyPlacement(isRetry) {
    let applied;
    let threw = false;
    try { applied = placeAll(); } catch (error) { applied = false; threw = true; }
    if (!applied) {
        // One single-shot retry of grace for asynchronous placement; a second
        // consecutive mismatch (or thrown error) is a rejection. Leave the
        // marker unchanged so bosn-widget never mistakes a withdrawal for a
        // fresh transition.
        if (!isRetry && !threw) {
            retryPending = true;
            retry.start();
            return;
        }
        failReadiness("geometry readback rejected");
        return;
    }
    pulseMarker();
}
retry.timeout.connect(function () {
    retry.stop();
    if (!retryPending) return;
    retryPending = false;
    verifyPlacement(true);
});
function probeReadiness() {
    const now = Date.now();
    if (pulsePending) {
        // KWin omits the callback on D-Bus errors. Report once per pending
        // request once 2 s have elapsed, without overlapping it or changing
        // click-time deadlines.
        const elapsed = now - pulseStartedAtMs;
        if (!pendingReported && (elapsed >= pendingWarnMs || elapsed < 0)) {
            pendingReported = true;
            reportReadiness("D-Bus callback pending");
        }
        return;
    }
    if (retryPending) return;
    if (holdMs > 0) {
        const sinceFailure = now - failedAtMs;
        if (sinceFailure >= 0 && sinceFailure < holdMs) return;
    }
    verifyPlacement(false);
}
registerShortcut(probeAction, "Bosn widget corner readiness probe", "", probeReadiness);
