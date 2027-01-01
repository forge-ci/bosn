// Execute the real compositor script against monitor/dock geometry and verify
// #940 zero-churn idle behavior + on-demand readiness probes (#484, #692).
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const script = fs.readFileSync('crates/bosn-service/src/bin/bosn/widget/placement.js', 'utf8');
const PROBE_ACTION = 'bosn-widget-corner-probe-v1';

let added;
const timers = [];
const shortcuts = new Map();
const calls = [];
const warnings = [];
let nowMs = 0;

function QTimer() {
    this.interval = 0;
    this.singleShot = false;
    this.active = false;
    this.stopped = undefined;
    this.nextFireMs = null;
    this.timeout = signal();
    this.start = () => {
        this.active = true;
        this.stopped = false;
        this.nextFireMs = nowMs + Math.max(1, this.interval || 1);
    };
    this.stop = () => {
        this.active = false;
        this.stopped = true;
        this.nextFireMs = null;
    };
    timers.push(this);
}

function registerShortcut(name, text, keySequence, callback) {
    shortcuts.set(name, {text, keySequence, callback});
    return true;
}

let markerPresent = false;
function callDBus(...args) {
    calls.push(args);
    const callback = args.at(-1);
    let result;
    if (args[3] === 'isScriptLoaded') result = markerPresent;
    else if (args[3] === 'unloadScript') { result = markerPresent; markerPresent = false; }
    else { result = markerPresent ? -1 : 3; markerPresent = true; }
    if (typeof callback === 'function') callback(result);
}

function advanceIdle(durationMs) {
    const targetMs = nowMs + durationMs;
    while (true) {
        let nextTimer = null;
        for (const timer of timers) {
            if (!timer.active || timer.nextFireMs === null || timer.nextFireMs > targetMs) continue;
            if (!nextTimer || timer.nextFireMs < nextTimer.nextFireMs) nextTimer = timer;
        }
        if (!nextTimer) {
            nowMs = targetMs;
            return;
        }
        nowMs = nextTimer.nextFireMs;
        if (nextTimer.singleShot) {
            nextTimer.active = false;
            nextTimer.nextFireMs = null;
        } else {
            nextTimer.nextFireMs = nowMs + Math.max(1, nextTimer.interval || 1);
        }
        nextTimer.timeout.emit();
    }
}

function signal() { const callbacks = []; return { connect: f => callbacks.push(f), emit: () => callbacks.forEach(f => f()) }; }
const screensChanged = signal(), virtualScreenGeometryChanged = signal(), removed = signal();
const dockChanged = signal();
// Some Plasma versions omit dock visibility signals; geometry still works.
const dock = {dock: true, frameGeometryChanged: dockChanged};
const bubble = { caption: 'bosn bubble', resourceClass: 'dev.bosn.widget', frameGeometry: {x: 2667, y: 761, width: 72, height: 72}, active: false, outputChanged: signal(), windowShown: signal() };
const panel = { caption: 'bosn panel', resourceClass: 'dev.bosn.widget', frameGeometry: {x: 20, y: 30, width: 420, height: 640}, active: false, outputChanged: signal(), windowShown: signal() };
const other = { caption: 'bosn bubble', resourceClass: 'other', frameGeometry: {x: 7, y: 8, width: 72, height: 72} };
let area = {x: 1423, y: 99, width: 2560, height: 1396};
let windowListCalls = 0;

vm.runInNewContext(script, {
    Date: {now: () => nowMs},
    QTimer, registerShortcut, callDBus,
    console: {warn: message => warnings.push(message)},
    KWin: {MaximizeArea: 1},
    workspace: {
        windowList: () => { windowListCalls++; return [bubble, panel, other, dock]; },
        clientArea: () => area,
        windowAdded: {connect: f => added = f},
        screensChanged, virtualScreenGeometryChanged, windowRemoved: removed
    }
});

assert.equal(JSON.stringify(bubble.frameGeometry), JSON.stringify({x: 3887, y: 1399, width: 72, height: 72}));
assert.equal(bubble.active, false);
assert.equal(bubble.keepAbove, true);
assert.equal(panel.frameGeometry.x, 3539);
assert.equal(panel.frameGeometry.y, 831);
assert.equal(panel.active, false);
assert.equal(other.frameGeometry.x, 7);
area = {x: -1600, y: 0, width: 1600, height: 860};
const next = {...bubble, frameGeometry: {x: 0, y: 0, width: 72, height: 72}};
added(next);
assert.equal(next.frameGeometry.x, -96);
assert.equal(next.frameGeometry.y, 764);
area = {x: 1423, y: 99, width: 2560, height: 1300};
dockChanged.emit();
assert.equal(bubble.frameGeometry.y, 1303);
area = {x: 1423, y: 99, width: 2560, height: 1396};
removed.emit();
assert.equal(bubble.frameGeometry.y, 1399);
area = {x: 0, y: 0, width: 1920, height: 1080};
screensChanged.emit();
assert.equal(bubble.frameGeometry.x, 1824);
assert.equal(bubble.frameGeometry.y, 984);
area = {x: 0, y: 0, width: 1280, height: 720};
virtualScreenGeometryChanged.emit();
assert.equal(bubble.frameGeometry.x, 1184);
area = {x: -1600, y: 0, width: 1600, height: 860};
bubble.outputChanged.emit();
assert.equal(bubble.frameGeometry.x, -96);
console.log('widget placement: dock clearance, negative monitor origin, autoload, focus and window scope passed');

// #940: Idle desktop must issue 0 D-Bus calls and 0 placeAll/windowList ticks.
const idleBeforeCalls = calls.length;
const idleBeforeLists = windowListCalls;
advanceIdle(5000);
assert.equal(calls.length, idleBeforeCalls, 'idle desktop must not issue D-Bus calls over 5s');
assert.equal(windowListCalls, idleBeforeLists, 'idle desktop must not poll workspace.windowList() over 5s');

const probeAction = shortcuts.get(PROBE_ACTION);
assert.ok(probeAction, `expected on-demand shortcut ${PROBE_ACTION} to be registered`);
assert.equal(probeAction.keySequence, '', 'readiness probe shortcut must not bind a default hotkey');
const probe = () => probeAction.callback();

probe();
assert.equal(calls.at(-1)[3], 'loadScript');
assert.equal(markerPresent, true);
probe();
assert.equal(calls.at(-1)[3], 'unloadScript');
assert.equal(markerPresent, false);
assert.deepEqual(warnings, []);

// Returning to idle after probing stays completely quiet.
const quietCalls = calls.length;
advanceIdle(5000);
assert.equal(calls.length, quietCalls, 'steady state after probes must remain silent');

// First flip marker to true so we also verify a geometry rejection never
// toggles the marker (which would look like a healthy flip to bosn-widget).
probe();
assert.equal(markerPresent, true);

// A compositor that rejects geometry withholds readiness without stopping the
// script (#692): one single-shot retry of grace for asynchronous placement,
// then one diagnostic, bounded wall-clock backoff (up to 60 s), and recovery
// on the first probe past cooldown even under 30 s refusal spacing.
let rejected = bubble.frameGeometry;
let accept = false;
let stored = rejected;
Object.defineProperty(bubble, 'frameGeometry', {get: () => accept ? stored : rejected, set: value => { stored = value; }});
area = {x: 0, y: 0, width: 800, height: 600};

// Transient asynchronous placement: first mismatch schedules one grace retry,
// and succeeds when geometry settles before that retry fires.
const asyncBefore = calls.length;
probe();
assert.equal(calls.length, asyncBefore, 'a first mismatch waits one grace retry for asynchronous placement');
assert.deepEqual(warnings, []);
accept = true;
advanceIdle(200);
assert.equal(calls.at(-1)[3], 'unloadScript', 'transient async mismatch flips marker once settled');
assert.equal(markerPresent, false);
assert.deepEqual(warnings, []);

// Persistent rejection: first flip marker to true, then reject geometry.
probe();
assert.equal(markerPresent, true);
accept = false;
area = {x: 0, y: 0, width: 640, height: 480};
const beforeCalls = calls.length;
const beforeLists = windowListCalls;
probe();
assert.equal(calls.length, beforeCalls, 'a first mismatch waits one grace retry');
assert.deepEqual(warnings, []);
advanceIdle(200);
assert.equal(calls.length, beforeCalls, 'geometry rejection must not toggle the readiness marker');
assert.equal(markerPresent, true, 'marker stays unchanged on rejection so bosn-widget observes StalePulse');
assert.equal(warnings.length, 1);
assert.match(warnings[0], /geometry readback rejected.*bosn widget install/);

// 200 s of rapid probes (400 probes at 500 ms spacing) stay bounded by
// exponential wall-clock backoff up to 60 s.
for (let i = 0; i < 400; i++) {
    probe();
    advanceIdle(500);
}
assert.equal(warnings.length, 1, 'a persisting rejection is reported once per transition');
assert.equal(calls.length, beforeCalls, 'rejected probes must not churn KWin script registry');
const rejectedChecks = windowListCalls - beforeLists;
assert.ok(rejectedChecks <= 24, `wall-clock backoff bounds placement checks while rejected (${rejectedChecks})`);

// Idle time while failing also issues zero work.
const failedIdleLists = windowListCalls;
advanceIdle(5000);
assert.equal(windowListCalls, failedIdleLists, 'idle desktop while failing must not poll');

// Recovery under realistic placement.rs REFUSAL_TTL = 30 s probe spacing:
// even at the 60 s backoff ceiling, recovery completes within <= 2 probes (60 s).
accept = true;
let recoveryProbes = 0;
for (let i = 0; i < 3 && warnings.length < 2; i++) {
    advanceIdle(30000);
    probe();
    advanceIdle(200);
    recoveryProbes++;
}
assert.ok(recoveryProbes <= 2, `recovery past 60s ceiling must complete within 2x 30s probes (took ${recoveryProbes})`);
assert.equal(warnings.length, 2, 'recovery is reported once');
assert.match(warnings[1], /recovered/);
const marks = calls.length;
probe();
probe();
assert.ok(calls.length > marks, 'readiness probes resume after recovery');
console.log('widget placement: zero idle churn, async grace, wall-clock backoff and recovery passed');
