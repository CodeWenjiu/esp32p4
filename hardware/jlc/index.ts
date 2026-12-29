// Bundled with a single, locally validated board. No project upload or library lookup.
import board from './board.json';

const mil = (mm: number) => mm / 0.0254;
const silk = 3, outline = 11, multilayer = 12;
const title = 'ESP32-P4 Mini 背板';
const message = (s: string) => eda.sys_Dialog.showInformationMessage(s, title);

// Polygon sources use SVG coordinates. Other PCB primitives use Cartesian Y.
const contours = [board.outline, board.cutout].map((r): TPCB_PolygonSourceArray =>
    ['R', mil(r.x), mil(r.y), mil(r.width), mil(r.height), 0, mil(r.radius)]);
const pads = board.pads.map(p => {
    const size = mil(p.size);
    const shape = (p.shape === 'rect' ? ['RECT', size, size, 0] : ['ELLIPSE', size, size]) as TPCB_PrimitivePadShape;
    const hole = ['ROUND', mil(p.drill)] as TPCB_PrimitivePadHole;
    const id = p.number ? `${p.ref}.${p.number}` : p.ref;
    return [multilayer, id, mil(p.at[0]), -mil(p.at[1]), p.angle, shape, '', hole,
        0, 0, 0, p.plated, 0] as const;
});
const lines = board.lines.map(l => ['', silk, mil(l.start[0]), -mil(l.start[1]),
    mil(l.end[0]), -mil(l.end[1]), mil(l.width)] as const);
const texts = board.texts.map(t => [silk, mil(t.at[0]), -mil(t.at[1]), t.text,
    'default', mil(t.size), mil(t.width), 5, t.angle] as const);

async function activePCB() {
    const doc = await eda.dmt_SelectControl.getCurrentDocumentInfo();
    if (!doc?.uuid || doc.documentType !== 3) throw new Error('请打开 PCB 文档');
    return doc.uuid;
}

async function requireActive(uuid: string) {
    if (await activePCB() !== uuid) throw new Error('活动 PCB 已切换，请返回原文档检查');
}

function created(item: unknown, kind: string) {
    if (!item) throw new Error(`无法创建${kind}`);
}

async function render(uuid: string) {
    for (const source of contours) {
        const polygon = eda.pcb_MathPolygon.createPolygon(source);
        if (!polygon) throw new Error('无效的板框或开窗');
        await requireActive(uuid);
        created(await eda.pcb_PrimitivePolyline.create('', outline, polygon, mil(0.05), true), '轮廓');
    }
    for (const pad of pads) {
        await requireActive(uuid);
        created(await eda.pcb_PrimitivePad.create(...pad, undefined, undefined, undefined, true), pad[1]);
    }
    for (const line of lines) {
        await requireActive(uuid);
        created(await eda.pcb_PrimitiveLine.create(...line, true), '丝印线');
    }
    for (const text of texts) {
        await requireActive(uuid);
        created(await eda.pcb_PrimitiveString.create(...text, false, 0, false, true), text[3]);
    }
}

// Compare in mil (0.00254 mm tolerance). Canvas order and generated IDs are unstable.
function equal(a: unknown, b: unknown): boolean {
    if (typeof a === 'number' && typeof b === 'number') return Math.abs(a - b) < 0.1;
    if (Array.isArray(a) && Array.isArray(b)) {
        return a.length === b.length && a.every((v, i) => equal(v, b[i]));
    }
    return a === b;
}

function compare(label: string, expected: readonly unknown[], actual: unknown[]) {
    if (expected.length !== actual.length) throw new Error(`${label}数量不符：${actual.length}/${expected.length}`);
    for (const item of expected) {
        const i = actual.findIndex(a => equal(a, item));
        if (i < 0) throw new Error(`${label}不匹配，预期 (mil)：${JSON.stringify(item)}`);
        actual.splice(i, 1);
    }
}

async function check(uuid: string) {
    const shapes = await eda.pcb_PrimitivePolyline.getAll();
    compare('板框/开窗', contours.map(c => [outline, c, mil(0.05)]),
        shapes.map(s => [s.getState_Layer(), s.getState_Polygon().getSource(), s.getState_LineWidth()]));
    compare('孔/焊盘', pads, (await eda.pcb_PrimitivePad.getAll()).map(p => [
        p.getState_Layer(), p.getState_PadNumber(), p.getState_X(), p.getState_Y(),
        p.getState_Rotation(), p.getState_Pad(), p.getState_Net() ?? '', p.getState_Hole(),
        p.getState_HoleOffsetX(), p.getState_HoleOffsetY(), p.getState_HoleRotation(),
        p.getState_Metallization(), p.getState_PadType(),
    ]));
    compare('丝印线', lines, (await eda.pcb_PrimitiveLine.getAll()).map(l => [
        l.getState_Net() ?? '', l.getState_Layer(), l.getState_StartX(), l.getState_StartY(),
        l.getState_EndX(), l.getState_EndY(), l.getState_LineWidth(),
    ]));
    compare('丝印文字', texts, (await eda.pcb_PrimitiveString.getAll()).map(t => [
        t.getState_Layer(), t.getState_X(), t.getState_Y(), t.getState_Text(), t.getState_FontFamily(),
        t.getState_FontSize(), t.getState_LineWidth(), t.getState_AlignMode(), t.getState_Rotation(),
    ]));
    await requireActive(uuid);
}

export function activate() {}

let busy = false;
export async function draw() {
    if (busy) return;
    busy = true;
    try {
        const uuid = await activePCB();
        for (const locked of [false, true]) {
            const page = await eda.pcb_Primitive.findPrimitives({ locked, limit: 1 });
            if (page.items.length) throw new Error('已有图元，请新建空白双层 PCB；已有背板请用“核对背板”');
        }
        await requireActive(uuid);
        const { groupId } = await eda.pcb_Document.beginCommandGroup(title);
        try {
            await render(uuid);
            await requireActive(uuid);
            if (!await eda.pcb_Document.commitCommandGroup(groupId)) throw new Error('提交绘图失败');
        } catch (error) {
            if (await activePCB() !== uuid || !await eda.pcb_Document.rollbackCommandGroup(groupId)) {
                throw new Error(`未确认回滚，请检查原文档：${error}`);
            }
            throw error;
        }
        message('生成完成。请核对背板并运行 DRC，确认内框为铣空窗口后再保存。');
    } catch (error) {
        message(`生成失败：${error}`);
    } finally {
        busy = false;
    }
}

export async function verify() {
    try {
        await check(await activePCB());
        message('核对通过：板框、开窗、孔位、焊盘和丝印与生成数据一致。仍需 DRC 与实物试装。');
    } catch (error) {
        message(`核对失败：${error}`);
    }
}
