"""Changes the downloaded models so that they need less graphics memory and run on every DirectX 12 graphics card.

Usage: optimize_models.py <ben3 | lucida | sam3-vision | sam3-other | sam2-decoder> <original.onnx> <optimized.onnx>

The weights stay as they are, only the calculation steps around them change. make_patch.py then writes the difference
into a small file for the app. src/models.rs holds the checksums of the results, and the versions below reproduce them:
onnx 1.24.0, onnxsim 0.9.0, numpy 2.5.5

After any change, compare the results on the graphics card with those of the processor (example "engine_check" with and
without "cpu"). Numbers of 16 bits can overflow on the graphics card where the processor quietly uses 32 bits.
"""
import sys

import numpy as np
import onnx
from onnx import helper as h
from onnx import numpy_helper as nh

FLOAT, HALF = 1, 10


def index(g):
    """Which step makes a value, and which steps use it."""
    made = {o: n for n in g.node for o in n.output}
    used = {}
    for n in g.node:
        for i in n.input:
            used.setdefault(i, []).append(n)
    return made, used


def set_nodes(g, nodes):
    kept = [onnx.NodeProto.FromString(n.SerializeToString()) for n in nodes]
    del g.node[:]
    g.node.extend(kept)


def replace(g, old, new, at):
    """Puts `new` where step `at` was and drops `old`."""
    drop = {id(n) for n in old}
    out = []
    for n in g.node:
        if n is at:
            out += new
        elif id(n) not in drop:
            out.append(n)
    set_nodes(g, out)


def shapes(m):
    m = onnx.shape_inference.infer_shapes(m, data_prop=True)
    values = list(m.graph.value_info) + list(m.graph.output) + list(m.graph.input)
    return {v.name: [d.dim_value for d in v.type.tensor_type.shape.dim] for v in values}


def split_attention(m, min_tokens, groups, full):
    """Calculates large attention steps in groups of heads, one after another. `full` uses 32 bits for the scores."""
    g, shape, done = m.graph, shapes(m), 0

    def find():
        made, used = index(g)
        for soft in g.node:
            if soft.op_type != "Softmax" or soft.name.startswith("split_"):
                continue
            scale, scores = None, made.get(soft.input[0])
            if scores is not None and scores.op_type in ("Mul", "Div"):
                scale, scores = scores, made.get(scores.input[0])
            if scores is None or scores.op_type != "MatMul":
                continue
            size, after = shape.get(scores.output[0]), used[soft.output[0]]
            if not size or len(size) != 4 or size[-1] < min_tokens:
                continue
            if len(after) != 1 or after[0].op_type != "MatMul" or after[0].input[0] != soft.output[0]:
                continue
            if len(used[scores.output[0]]) == 1 and (scale is None or len(used[scale.output[0]]) == 1):
                return scores, scale, soft, after[0], size
        return None

    while hit := find():
        scores, scale, soft, mix, size = hit
        t = f"split_{done}"
        assert size[1] % groups == 0, size
        g.initializer.append(nh.from_array(np.array([size[1] // groups] * groups, np.int64), f"{t}_n"))
        new = []
        if scale is not None:
            new.append(h.make_node(scale.op_type, [scores.input[0], scale.input[1]], [f"{t}_q"], name=f"{t}_scale"))
        query = f"{t}_q" if scale is not None else scores.input[0]
        for name, src in (("q", query), ("k", scores.input[1]), ("v", mix.input[1])):
            parts = [f"{t}_{name}{i}" for i in range(groups)]
            new.append(h.make_node("Split", [src, f"{t}_n"], parts, name=f"{t}_split_{name}", axis=1))
        for i in range(groups):
            q, k, p = f"{t}_q{i}", f"{t}_k{i}", f"{t}_p{i}"
            if full:
                new.append(h.make_node("Cast", [q], [f"{t}_Q{i}"], name=f"{t}_cq{i}", to=FLOAT))
                new.append(h.make_node("Cast", [k], [f"{t}_K{i}"], name=f"{t}_ck{i}", to=FLOAT))
                q, k, p = f"{t}_Q{i}", f"{t}_K{i}", f"{t}_P{i}"
            new.append(h.make_node("MatMul", [q, k], [f"{t}_a{i}"], name=f"{t}_mm{i}"))
            new.append(h.make_node("Softmax", [f"{t}_a{i}"], [p], name=f"{t}_sm{i}", axis=-1))
            if full:
                new.append(h.make_node("Cast", [p], [f"{t}_p{i}"], name=f"{t}_cp{i}", to=HALF))
            new.append(h.make_node("MatMul", [f"{t}_p{i}", f"{t}_v{i}"], [f"{t}_o{i}"], name=f"{t}_mv{i}"))
        parts = [f"{t}_o{i}" for i in range(groups)]
        new.append(h.make_node("Concat", parts, [mix.output[0]], name=f"{t}_join", axis=1))
        replace(g, [x for x in (scores, scale, soft, mix) if x is not None], new, mix)
        done += 1
    print("attention steps split:", done)


def allow_zero(m):
    """DirectML refuses this setting, and no size here is zero, so it makes no difference."""
    done = 0
    for n in m.graph.node:
        for a in n.attribute:
            if a.name == "allowzero" and a.i == 1:
                a.i = 0
                done += 1
    print("allowzero removed:", done)


def early_mix(m):
    """Shrinks Lucida's last 192 channels to one before enlarging them, which gives the same result."""
    g = m.graph
    made, _ = index(g)
    weights = {i.name: i for i in g.initializer}

    def last_mix(n):
        cat = made.get(n.input[0]) if n.op_type == "Conv" else None
        return cat is not None and cat.op_type == "Concat" and nh.to_array(weights[n.input[1]]).shape == (1, 240, 1, 1)

    conv = next(n for n in g.node if last_mix(n))
    cat = made[conv.input[0]]
    resize, other = made[cat.input[0]], cat.input[1]
    assert resize.op_type == "Resize"
    w = nh.to_array(weights[conv.input[1]])
    size = nh.to_array(weights[resize.input[3]]).copy()
    size[1] = 1
    g.initializer.append(nh.from_array(w[:, :192].copy(), "mix_a"))
    g.initializer.append(nh.from_array(w[:, 192:].copy(), "mix_b"))
    g.initializer.append(nh.from_array(size, "mix_size"))
    up = onnx.NodeProto()
    up.CopyFrom(resize)
    up.name = "mix_resize"
    del up.input[:]
    up.input.extend(["mix_low", "", "", "mix_size"])
    up.output[0] = "mix_up"
    new = [
        h.make_node("Conv", [resize.input[0], "mix_a"], ["mix_low"], name="mix_conv_a", kernel_shape=[1, 1]),
        up,
        h.make_node("Conv", [other, "mix_b", conv.input[2]], ["mix_high"], name="mix_conv_b", kernel_shape=[1, 1]),
        h.make_node("Add", ["mix_up", "mix_high"], [conv.output[0]], name="mix_add"),
    ]
    replace(g, [resize, cat, conv], new, conv)


def join_samples(m, group=7):
    """Joins Lucida's 300 small convolutions, one per sampling position, into larger ones of seven positions each."""
    g = m.graph
    weights = {i.name for i in g.initializer}
    made, used = index(g)
    new, drop, done = [], set(), 0

    def small(n):
        return n is not None and n.op_type == "Conv" and n.input[1] in weights and len(used[n.output[0]]) == 1

    def link(n):
        return n is not None and n.op_type == "Add" and small(made.get(n.input[1]))

    for top in list(g.node):
        after = used.get(top.output[0], [])
        if not link(top) or (len(after) == 1 and link(after[0]) and after[0].input[0] == top.output[0]):
            continue
        convs, adds, n = [], [], top
        while link(n):
            adds.append(n)
            convs.append(made[n.input[1]])
            n = made.get(n.input[0])
        if not small(n) or len(convs) + 1 < 9:
            continue
        convs.append(n)
        convs.reverse()
        bias = [c.input[2] for c in convs if len(c.input) > 2]
        assert len(bias) <= 1, bias
        t, before = f"deform_{done}", None
        rows = [convs[i : i + group] for i in range(0, len(convs), group)]
        for j, row in enumerate(rows):
            last = j == len(rows) - 1
            x = [row[0].input[0], row[0].input[1]]
            if len(row) > 1:
                x = [f"{t}_x{j}", f"{t}_w{j}"]
                new.append(h.make_node("Concat", [c.input[1] for c in row], [x[1]], name=f"{t}_weights{j}", axis=1))
                new.append(h.make_node("Concat", [c.input[0] for c in row], [x[0]], name=f"{t}_cat{j}", axis=1))
            y = f"{t}_y{j}"
            new.append(h.make_node("Conv", x + (bias if last else []), [y], name=f"{t}_conv{j}", kernel_shape=[1, 1]))
            if before:
                total = top.output[0] if last else f"{t}_s{j}"
                new.append(h.make_node("Add", [before, y], [total], name=f"{t}_add{j}"))
                y = f"{t}_s{j}"
            before = y
        drop |= {id(x) for x in adds + convs}
        done += 1
    set_nodes(g, [n for n in g.node if id(n) not in drop] + new)
    print("groups of samples joined:", done)


def full_sampling(m):
    """Samples in 32 bits, because DirectML has no fast version for 16 bits."""
    casts, out, done = {}, [], 0
    for n in m.graph.node:
        if n.op_type != "GridSample":
            out.append(n)
            continue
        for i in range(2):
            x = n.input[i]
            if x not in casts:
                casts[x] = f"full_{len(casts)}"
                out.append(h.make_node("Cast", [x], [casts[x]], name=casts[x], to=FLOAT))
            n.input[i] = casts[x]
        result, n.output[0] = n.output[0], f"sampled_{done}"
        out += [n, h.make_node("Cast", [f"sampled_{done}"], [result], name=f"half_{done}", to=HALF)]
        done += 1
    set_nodes(m.graph, out)
    print("sampling steps in 32 bits:", done)


def older_opset(m):
    """Declares version 19 of the operators, because DirectML has no GridSample of version 20."""
    for n in m.graph.node:
        if n.op_type == "GridSample":
            for a in n.attribute:
                if a.name == "mode":
                    assert a.s == b"linear"
                    a.s = b"bilinear"
        if n.op_type == "Gelu":
            assert all(a.name != "approximate" or a.s == b"none" for a in n.attribute)
            del n.attribute[:]
            n.domain = "com.microsoft"
    del m.opset_import[:]
    m.opset_import.extend([h.make_opsetid("", 19), h.make_opsetid("com.microsoft", 1)])


def order(m, first_input_first):
    """Stores the steps depth first. ONNX Runtime walks back from the result and takes the step stored last first, so
    `first_input_first` False makes it finish the first input of every step before the second. That way fewer large
    values exist at the same time."""
    g = m.graph
    made, _ = index(g)
    out, seen = [], set()
    for o in g.output:
        todo = [(made[o.name], False)]
        while todo:
            n, ready = todo.pop()
            if ready:
                out.append(n)
                continue
            if id(n) in seen:
                continue
            seen.add(id(n))
            todo.append((n, True))
            for i in reversed(list(n.input)) if first_input_first else n.input:
                if i in made and id(made[i]) not in seen:
                    todo.append((made[i], False))
    set_nodes(g, out)


def tidy(m):
    used = {i for n in m.graph.node for i in n.input} | {o.name for o in m.graph.output}
    keep = [i for i in m.graph.initializer if i.name in used]
    del m.graph.initializer[:]
    m.graph.initializer.extend(keep)
    del m.graph.value_info[:]
    m.producer_name = m.doc_string = ""


def many_rows(m):
    """Lets SAM 2.1 take the features of the picture once and repeats them inside for every row of points."""
    g = m.graph
    _, used = index(g)
    g.initializer.append(nh.from_array(np.array([1, 1, 1], np.int64), "rows_ones"))
    add = [
        h.make_node("Shape", ["input_points"], ["rows_shape"], name="rows_shape", start=0, end=1),
        h.make_node("Concat", ["rows_shape", "rows_ones"], ["rows_size"], name="rows_size", axis=0),
    ]
    for i in g.input:
        if i.name.startswith("image_embeddings"):
            i.type.tensor_type.shape.dim[0].dim_value = 1
            (cast,) = used[i.name]
            assert cast.op_type == "Cast"
            many = cast.output[0]
            cast.output[0] = many + "_one"
            add += [cast, h.make_node("Expand", [many + "_one", "rows_size"], [many], name="rows_" + i.name)]
    moved = {id(n) for n in add}
    set_nodes(g, add + [n for n in g.node if id(n) not in moved])


def main():
    what, source, target = sys.argv[1:4]
    # The weights of SAM 2.1 lie in a file of their own that stays as it is.
    m = onnx.load(source, load_external_data=what != "sam2-decoder")
    if what == "ben3":
        split_attention(m, 1000, 12, full=True)
    elif what == "lucida":
        import onnxsim

        order(m, first_input_first=True)
        del m.graph.value_info[:]
        m, ok = onnxsim.simplify(m)
        assert ok
        early_mix(m)
        join_samples(m)
        full_sampling(m)
        older_opset(m)
        order(m, first_input_first=False)
        tidy(m)
    elif what == "sam3-vision":
        allow_zero(m)
        split_attention(m, 2000, 8, full=False)
    elif what == "sam3-other":
        allow_zero(m)
    elif what == "sam2-decoder":
        many_rows(m)
    else:
        sys.exit(__doc__)
    if what != "sam2-decoder":
        onnx.checker.check_model(m)
    onnx.save(m, target)


if __name__ == "__main__":
    main()
