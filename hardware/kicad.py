"""Place Zener's footprints on a fresh board and read back the supported geometry."""

import math
from pathlib import Path

import pcbnew as pcb


# KiCad stores integer nm. Ignore only rounding at arc midpoints on save/reload.
def point(vec):
    return tuple(round(pcb.ToMM(n), 5) for n in (vec.x, vec.y))


def vector(x, y):
    return pcb.VECTOR2I(round(x * 1e6), round(y * 1e6))


def require(condition, description):
    if not condition:
        raise ValueError(description)


def contours(plan):
    for rect in (plan["outline"], plan["cutout"]):
        x, y, r = rect["x"], rect["y"], rect["radius"]
        u, v = x + rect["width"], y + rect["height"]
        a = r * (1 - math.sqrt(0.5))
        yield [(x + r, y), (u - r, y)]
        yield [(u - r, y), (u - a, y + a), (u, y + r)]
        yield [(u, y + r), (u, v - r)]
        yield [(u, v - r), (u - a, v - a), (u - r, v)]
        yield [(u - r, v), (x + r, v)]
        yield [(x + r, v), (x + a, v - a), (x, v - r)]
        yield [(x, v - r), (x, y + r)]
        yield [(x, y + r), (x + a, y + a), (x + r, y)]


def placements(board, plan):
    origin = vector(*plan["origin"])
    require(board.GetCopperLayerCount() == 2, "expected two copper layers")
    require(not board.GetTracks() and not board.Zones(), "routing and zones are not supported")
    items = board.GetFootprints()
    by_ref = {fp.GetReference(): fp for fp in items}
    require(
        len(items) == len(by_ref) and set(by_ref) == {p["ref"] for p in plan["placements"]},
        "Zener components differ from mechanical layout",
    )
    for placement in plan["placements"]:
        ref = placement["ref"]
        fp = by_ref[ref]
        socket = ref.startswith("J")
        name = "PinSocket_2x17_P1.27mm_Vertical" if socket else "MountingHole_2.7mm_M2.5_DIN965"
        require(
            fp.GetFPIDAsString().endswith(":" + name) and fp.GetLayer() == pcb.F_Cu,
            f"{ref}: unsupported footprint or side",
        )
        # Socket origin is pin 1, not the midpoint of its 2 x 17 grid.
        angle = placement["angle"]
        at = origin + vector(*placement["at"])
        if socket:
            a = math.radians(angle)
            at += vector(
                0.635 * math.cos(a) - 10.16 * math.sin(a),
                -0.635 * math.sin(a) - 10.16 * math.cos(a),
            )
        yield fp, at, angle, socket


def place(path, plan):
    staging = Path(__file__).resolve().parents[1] / "target"
    require(path.resolve().is_relative_to(staging.resolve()), "not a staging board")
    board = pcb.LoadBoard(str(path.resolve()))
    require(not board.GetDrawings(), "expected an unplaced board")
    for fp, at, angle, socket in placements(board, plan):
        fp.SetPosition(at)
        fp.SetOrientationDegrees(angle)
        fp.SetLocked(True)
        fp.Reference().SetVisible(socket)

    origin = vector(*plan["origin"])

    def stroke(points, layer, width):
        shape = pcb.PCB_SHAPE(board)
        pts = [origin + vector(*p) for p in points]
        if len(pts) == 3:
            shape.SetShape(pcb.SHAPE_T_ARC)
            shape.SetArcGeometry(*pts)
        else:
            shape.SetShape(pcb.SHAPE_T_SEGMENT)
            shape.SetStart(pts[0])
            shape.SetEnd(pts[1])
        shape.SetWidth(pcb.FromMM(width))
        shape.SetLayer(layer)
        shape.SetLocked(True)
        board.Add(shape)

    for edge in contours(plan):
        stroke(edge, pcb.Edge_Cuts, 0.05)
    for line in plan["lines"]:
        stroke([line["start"], line["end"]], pcb.F_SilkS, line["width"])
    for t in plan["texts"]:
        label = pcb.PCB_TEXT(board)
        label.SetText(t["text"])
        label.SetPosition(origin + vector(*t["at"]))
        label.SetLayer(pcb.F_SilkS)
        label.SetTextSize(vector(t["size"], t["size"]))
        label.SetTextThickness(pcb.FromMM(t["size"] * 0.16))
        label.SetTextAngleDegrees(t["angle"])
        board.Add(label)
    require(pcb.SaveBoard(str(path.resolve()), board, True), "KiCad save failed")


def read_board(path, plan):
    board = pcb.LoadBoard(str(path.resolve()))
    origin = vector(*plan["origin"])
    result = dict(plan, pads=[], lines=[], texts=[])
    nets = set()
    remaining = list(contours(plan))

    for fp, at, angle, socket in placements(board, plan):
        ref = fp.GetReference()
        require(
            fp.IsLocked()
            and fp.GetPosition() == at
            and math.isclose((fp.GetOrientationDegrees() - angle + 180) % 360, 180),
            f"{ref}: placement mismatch",
        )
        require(
            fp.Reference().IsVisible() == socket and not fp.Value().IsVisible(),
            f"{ref}: unexpected reference/value visibility",
        )
        pads = list(fp.Pads())
        numbers = {str(i) for i in range(1, 35)} if socket else {""}
        require(
            len(pads) == len(numbers) and {p.GetNumber() for p in pads} == numbers,
            f"{ref}: incorrect pads",
        )
        for p in pads:
            number = p.GetNumber()
            square = number == "1"
            require(
                p.GetAttribute() == (pcb.PAD_ATTRIB_PTH if socket else pcb.PAD_ATTRIB_NPTH)
                and p.GetShape() == (pcb.PAD_SHAPE_RECT if square else pcb.PAD_SHAPE_CIRCLE)
                and p.GetDrillShape() == pcb.PAD_DRILL_SHAPE_CIRCLE
                and point(p.GetSize()) == ((1, 1) if socket else (2.7, 2.7))
                and point(p.GetDrillSize()) == ((0.7, 0.7) if socket else (2.7, 2.7)),
                f"{ref}.{number}: unsupported pad or drill",
            )
            if socket:
                net = p.GetNetCode()
                require(
                    net and net not in nets and p.GetPinType() == "no_connect",
                    f"{ref}.{number}: only independent NC contacts are supported",
                )
                nets.add(net)
            else:
                require(not p.GetNetCode() and p.GetPosition() == at, f"{ref}: invalid NPTH")
            result["pads"].append(
                {
                    "ref": ref,
                    "number": number,
                    "at": point(p.GetPosition() - origin),
                    "angle": p.GetOrientationDegrees() % 360,
                    "plated": socket,
                    "size": pcb.ToMM(p.GetSizeX()),
                    "drill": pcb.ToMM(p.GetDrillSizeX()),
                    "shape": "rect" if square else "circle",
                }
            )

    def silk(item):
        require(item.GetLayer() == pcb.F_SilkS, "only front silk is supported")
        if item.GetClass() == "PCB_SHAPE":
            require(item.GetShape() == pcb.SHAPE_T_SEGMENT, "unsupported silk shape")
            result["lines"].append(
                {
                    "start": point(item.GetStart() - origin),
                    "end": point(item.GetEnd() - origin),
                    "width": pcb.ToMM(item.GetWidth()),
                }
            )
        else:
            require(
                item.GetClass() in ("PCB_TEXT", "PCB_FIELD") and not item.IsMirrored(),
                "unsupported silk text",
            )
            result["texts"].append(
                {
                    "text": item.GetText(),
                    "at": point(item.GetPosition() - origin),
                    "size": pcb.ToMM(item.GetTextSize().x),
                    "width": pcb.ToMM(item.GetTextThickness()),
                    "angle": item.GetTextAngleDegrees() % 360,
                }
            )

    for item in board.GetDrawings():
        if item.GetLayer() != pcb.Edge_Cuts:
            silk(item)
            continue
        require(
            item.IsLocked()
            and item.GetShape() in (pcb.SHAPE_T_SEGMENT, pcb.SHAPE_T_ARC)
            and item.GetWidth() == 50000,
            "unexpected edge",
        )
        pts = [item.GetStart(), item.GetEnd()]
        if item.GetShape() == pcb.SHAPE_T_ARC:
            pts.insert(1, item.GetArcMid())
        for edge in remaining:
            if len(pts) == len(edge) and all(
                math.dist(point(p - origin), q) < 0.00002 for p, q in zip(pts, edge)
            ):
                remaining.remove(edge)
                break
        else:
            raise ValueError(f"unknown board edge at {point(pts[0] - origin)}")
    require(not remaining, "incomplete board outline or window")
    for fp in board.GetFootprints():
        if fp.Reference().IsVisible():
            silk(fp.Reference())
        for item in fp.GraphicalItems():
            if item.GetLayer() == pcb.F_SilkS:
                silk(item)
    for key in ("lines", "texts", "pads"):
        result[key].sort(key=lambda item: tuple(item.values()))
    return result
