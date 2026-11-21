// The dashboard's log viewer renders terminal output: SGR colours and
// attributes, carriage-return overwrites, backspace and erase-line, and drops
// every other control sequence instead of painting it as a glyph.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const source = fs.readFileSync('crates/bosn-service/src/ci/ui/assets/app.js', 'utf8');
const start = source.indexOf('// ANSI-BEGIN');
const end = source.indexOf('// ANSI-END');
assert.ok(start >= 0 && end > start, 'app.js carries the ANSI renderer block');
const context = vm.createContext({});
vm.runInContext(source.slice(start, end) + '\nthis.ansiSegments = ansiSegments;', context);
const segs = (text) => JSON.parse(JSON.stringify(context.ansiSegments(text)));
const plain = (text) => segs(text).map(s => s.text).join('');

// The reported line: cargo-nextest's coloured PASS row.
const line = '\u001b[32;1m        PASS\u001b[0m [   1.999s] \u001b[35;1mbosn-engine::native_process\u001b[0m \u001b[34;1mstream\u001b[0m';
assert.equal(plain(line), '        PASS [   1.999s] bosn-engine::native_process stream');
assert.ok(!plain(line).includes('\u001b'));
const pass = segs(line).find(s => s.text.includes('PASS'));
assert.deepEqual(pass.classes, ['ansi-bold', 'ansi-fg-2']);
assert.deepEqual(segs(line).find(s => s.text === ' [   1.999s] ').classes, []);
assert.deepEqual(segs(line).find(s => s.text.includes('native')).classes, ['ansi-bold', 'ansi-fg-5']);

// Bright, background, 256-colour and truecolour, inverse, reset of one attribute.
assert.deepEqual(segs('\u001b[91mx').at(0).classes, ['ansi-fg-9']);
assert.deepEqual(segs('\u001b[44mx').at(0).classes, ['ansi-bg-4']);
assert.deepEqual(segs('\u001b[38;5;196mx').at(0).color, 'rgb(255,0,0)');
assert.deepEqual(segs('\u001b[38;5;244mx').at(0).color, 'rgb(128,128,128)');
assert.deepEqual(segs('\u001b[38;2;1;2;3;48;2;4;5;6mx').at(0).color, 'rgb(1,2,3)');
assert.deepEqual(segs('\u001b[38;2;1;2;3;48;2;4;5;6mx').at(0).background, 'rgb(4,5,6)');
assert.deepEqual(segs('\u001b[1;4;3;9;2mx\u001b[22;24mY').map(s => s.classes),
  [['ansi-bold', 'ansi-dim', 'ansi-italic', 'ansi-underline', 'ansi-strike'], ['ansi-italic', 'ansi-strike']]);
assert.deepEqual(segs('\u001b[7;31mx').at(0).classes, ['ansi-inverse', 'ansi-fg-1']);
assert.deepEqual(segs('\u001b[31mx\u001b[39my\u001b[mz').map(s => s.classes), [['ansi-fg-1'], [], []]);

// Carriage returns overwrite like a terminal; CRLF is a plain line end.
assert.equal(plain('10%\r20%\r100%'), '100%');
assert.equal(plain('abcdef\rXY'), 'XYcdef');
assert.equal(plain('abcdef\rXY\u001b[K'), 'XY');
assert.equal(plain('done\r'), 'done');
assert.equal(plain('ab\bC'), 'aC');
// Other sequences vanish: cursor moves, OSC titles and hyperlinks (text kept), charset picks.
assert.equal(plain('\u001b[2J\u001b[?25lgo\u001b[?25h'), 'go');
assert.equal(plain('\u001b]0;title\u0007a\u001b]8;;http://x\u001b\\link\u001b]8;;\u001b\\b'), 'alinkb');
assert.equal(plain('\u001b(Bok\u001b='), 'ok');
assert.equal(plain('tab\there\u0000\u0007'), 'tab\there');
// Text that is not terminal output, including a lone or truncated escape, stays readable.
assert.equal(plain('plain ✓ café'), 'plain ✓ café');
assert.equal(plain('cut \u001b[3'), 'cut ');
assert.deepEqual(segs(''), []);
console.log('ansi log rendering: ok');
