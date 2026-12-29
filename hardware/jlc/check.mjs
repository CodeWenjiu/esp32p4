// Execute the packaged entry points against an in-memory model of the editor APIs.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';

const [bundle, boardFile] = process.argv.slice(2);
const board = JSON.parse(readFileSync(boardFile, 'utf8'));
const code = readFileSync(bundle, 'utf8');
const fields = {
    Polyline: 'Net Layer Polygon LineWidth PrimitiveLock',
    Pad: 'Layer PadNumber X Y Rotation Pad Net Hole HoleOffsetX HoleOffsetY HoleRotation Metallization PadType',
    Line: 'Net Layer StartX StartY EndX EndY LineWidth PrimitiveLock',
    String: 'Layer X Y Text FontFamily FontSize LineWidth AlignMode Rotation Reverse Expansion Mirror PrimitiveLock',
};

function editor(failPad = false) {
    const canvas = [], history = [], messages = [];
    const eda = {
        dmt_SelectControl: { getCurrentDocumentInfo: async () => ({ uuid: 'test', documentType: 3 }) },
        pcb_MathPolygon: { createPolygon: source => ({ getSource: () => source }) },
        pcb_Primitive: { findPrimitives: async () => ({ items: canvas }) },
        pcb_Document: {
            async beginCommandGroup() {
                history.push('begin');
                return { groupId: 'test' };
            },
            async commitCommandGroup(id) {
                history.push('commit');
                return id === 'test';
            },
            async rollbackCommandGroup(id) {
                history.push('rollback');
                canvas.length = 0;
                return id === 'test';
            },
        },
        sys_Dialog: { showInformationMessage: text => messages.push(text) },
    };
    for (const [kind, names] of Object.entries(fields)) {
        eda['pcb_Primitive' + kind] = {
            async create(...args) {
                if (failPad && kind === 'Pad') return undefined;
                const item = { kind, args };
                names.split(' ').forEach((name, i) => { item['getState_' + name] = () => args[i]; });
                canvas.push(item);
                return item;
            },
            getAll: async () => canvas.filter(p => p.kind === kind),
        };
    }
    const ctx = { eda };
    runInNewContext(code, ctx, { filename: bundle });
    return { api: ctx.edaEsbuildExportName, canvas, history, messages };
}

const { api, canvas, history, messages } = editor();
await api.draw();
assert.deepEqual(history, ['begin', 'commit'], messages.at(-1));
const commands = kind => canvas.filter(p => p.kind === kind).map(p => p.args);
const mil = mm => mm * 1000 / 25.4;
const xy = ([x, y]) => [mil(x), -mil(y)];
// Round only for the comparison; JSON also normalizes arrays from the other VM realm.
const normalized = value => JSON.stringify(value, (_, v) => typeof v === 'number' ? +v.toFixed(6) : v);
function compare(actual, expected) {
    assert.deepEqual(actual.map(normalized).sort(), expected.map(normalized).sort());
}
compare(commands('Polyline').map(([net, layer, poly, width, lock]) => [net, layer, poly.getSource(), width, lock]),
    [board.outline, board.cutout].map(r => ['', 11, ['R', mil(r.x), mil(r.y), mil(r.width), mil(r.height), 0, mil(r.radius)], mil(0.05), true]));
compare(commands('Pad').map(a => a.slice(0, 13)), board.pads.map(p => {
    const id = p.number ? `${p.ref}.${p.number}` : p.ref;
    const size = mil(p.size);
    const shape = p.shape === 'rect' ? ['RECT', size, size, 0] : ['ELLIPSE', size, size];
    return [12, id, ...xy(p.at), p.angle, shape, '', ['ROUND', mil(p.drill)], 0, 0, 0, p.plated, 0];
}));
compare(commands('Line'), board.lines.map(l => ['', 3, ...xy(l.start), ...xy(l.end), mil(l.width), true]));
compare(commands('String'), board.texts.map(t => [3, ...xy(t.at), t.text, 'default', mil(t.size),
    mil(t.width), 5, t.angle, false, 0, false, true]));

await api.verify();
assert.match(messages.at(-1), /核对通过/);
await api.draw();
assert.match(messages.at(-1), /已有图元/);
assert.deepEqual(history, ['begin', 'commit']);
commands('Pad')[0][2] += mil(1);
await api.verify();
assert.match(messages.at(-1), /核对失败.*焊盘/);
const failed = editor(true);
await failed.api.draw();
assert.deepEqual(failed.history, ['begin', 'rollback']);
assert.equal(failed.canvas.length, 0);
console.log(`Extension mock: ${canvas.length} primitives, readback, drift, redraw and rollback OK`);
