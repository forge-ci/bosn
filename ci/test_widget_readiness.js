// Exercise the installed script against KWin's actual duplicate-name behavior
// and #940's steady-state zero-churn readiness contract.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const script = fs.readFileSync('crates/bosn-service/src/bin/bosn/widget/placement.js', 'utf8');
const PROBE_ACTION = 'bosn-widget-corner-probe-v1';

function signal() {
    const callbacks = [];
    return {connect: callback => callbacks.push(callback), emit: () => callbacks.forEach(callback => callback())};
}

function createHarness(initialMarker, mode = 'ordinary') {
    let present = initialMarker;
    const timers = [];
    const shortcuts = new Map();
    const transitions = [];
    let pendingDelete = false;
    let mutations = 0;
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

    function callDBus(...args) {
        const callback = args.at(-1);
        let result;
        switch (args[3]) {
        case 'isScriptLoaded':
            if (mode === 'missing-callback') return;
            result = mode === 'invalid-query' ? 'true' : present;
            break;
        case 'loadScript':
            mutations++;
            result = mode === 'rejected-load' || present ? -1 : 3;
            if (result >= 0) { present = true; transitions.push(present); }
            break;
        case 'unloadScript':
            mutations++;
            result = mode === 'rejected-unload' ? false : present;
            if (result) {
                if (mode === 'deferred-delete') pendingDelete = true;
                else { present = false; transitions.push(present); }
            }
            break;
        default: throw new Error('unexpected compositor method');
        }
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

    const workspace = {
        windowList: () => [], windowAdded: signal(), windowRemoved: signal(),
        screensChanged: signal(), virtualScreenGeometryChanged: signal()
    };
    vm.runInNewContext(script, {
        Date: {now: () => nowMs},
        QTimer, registerShortcut, callDBus, workspace,
        console: {warn: message => warnings.push(message)},
        KWin: {MaximizeArea: 1}
    });

    return {
        advanceIdle,
        completeDeferredDelete: () => {
            if (pendingDelete) {
                pendingDelete = false;
                present = false;
                transitions.push(present);
            }
        },
        get mutations() { return mutations; },
        get shortcuts() { return shortcuts; },
        get timers() { return timers; },
        get transitions() { return transitions; },
        get warnings() { return warnings; },
        probe: () => {
            const action = shortcuts.get(PROBE_ACTION);
            assert.ok(action, `expected on-demand shortcut ${PROBE_ACTION} to be registered`);
            assert.equal(action.keySequence, '', 'readiness probe shortcut must not bind a default hotkey');
            action.callback();
        }
    };
}

function verify(initialMarker, mode = 'ordinary') {
    const h = createHarness(initialMarker, mode);
    // #940: 5 seconds of idle desktop must issue 0 KWin script-registry mutations.
    h.advanceIdle(5000);
    assert.equal(
        h.mutations,
        0,
        `idle desktop must issue 0 loadScript/unloadScript mutations over 5s (got ${h.mutations})`
    );
    assert.deepEqual(h.transitions, [], 'idle desktop must not synthesize readiness transitions');

    if (mode === 'missing-callback') {
        h.probe();
        h.advanceIdle(500);
        h.probe();
        assert.equal(h.warnings.length, 0, 'callback pending under 2s must not warn prematurely');
        // Next probe past 2s (e.g., after placement.rs REFUSAL_TTL = 30s) reports once.
        h.advanceIdle(30000);
        h.probe();
        h.advanceIdle(30000);
        h.probe();
        assert.equal(h.mutations, 0, 'pending requests must not manufacture readiness transitions');
        assert.deepEqual(h.transitions, []);
        assert.equal(h.warnings.length, 1, 'a missing callback must produce one bounded diagnostic');
        assert.match(h.warnings[0], /pending.*bosn widget install/);
        return;
    }

    if (mode === 'invalid-query' || mode === 'rejected-load' || mode === 'rejected-unload') {
        // #692: fail closed with wall-clock backoff; retries inside cooldown are held.
        h.probe();
        h.advanceIdle(250);
        h.probe();
        h.advanceIdle(350);
        h.probe();
        const mutationsAfterProbes = h.mutations;
        h.advanceIdle(5000);
        assert.equal(h.mutations, mutationsAfterProbes, 'idle time while failing must not mutate registry');
        assert.deepEqual(h.transitions, []);
        assert.equal(h.mutations, mode === 'invalid-query' ? 0 : 2);
        assert.equal(h.warnings.length, 1, 'failure must emit one actionable diagnostic');
        assert.match(h.warnings[0], /bosn widget install/);
        return;
    }

    for (let i = 0; i < 3; i++) {
        // KWin unloadScript schedules deleteLater; completion is not removal.
        if (i === 2) h.completeDeferredDelete();
        h.probe();
        h.advanceIdle(500);
    }
    const mutationsAfterProbes = h.mutations;
    h.advanceIdle(5000);
    assert.equal(
        h.mutations,
        mutationsAfterProbes,
        'returning to idle after probing must not resume periodic KWin script-registry mutations'
    );
    assert.deepEqual(h.warnings, [], 'healthy readiness stays quiet');
    assert.deepEqual(
        h.transitions,
        mode === 'deferred-delete' ? [false, true] : initialMarker ? [false, true, false] : [true, false, true]
    );
}

verify(false);
verify(true);
verify(true, 'deferred-delete');
verify(false, 'invalid-query');
verify(false, 'missing-callback');
verify(false, 'rejected-load');
verify(true, 'rejected-unload');
console.log('widget readiness: zero idle churn, on-demand probes, deferred deletion and invalid/pending replies passed');
