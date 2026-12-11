"""Reference for the face-matching parity test (P2-10).

Builds per-person prototype matrices from the stored person assignment of
`fixtures/out/cluster/real_faces` (64 faces per person at most, `min(3,
max(1, n // 4))` prototypes, as `_load_person_prototype_matrix` without the
quality filter) and scores every face like `_match_unassigned_to_existing`
(chunks of 512, threshold 0.62, margin 0.05, no video pooling). Writes
`real_faces/matching.json`.

`compute_person_prototypes` is executed from its source text, so `app` is
never imported (scripts/rust_port/_isolate.py is not needed).

    .venv/Scripts/python -I scripts/rust_port/dump_matching_fixture.py
"""

import ast
import json
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _isolate import python_source_root

REPO = Path(__file__).resolve().parents[2]
CASE = REPO / "docs" / "rust-port" / "fixtures" / "out" / "cluster" / "real_faces"
THRESHOLD, MARGIN, CAP, KMAX = 0.62, 0.05, 64, 3


def load_prototype_function():
    source = (python_source_root() / "app" / "tasks" / "clustering_algorithms.py").read_text(encoding="utf-8")
    tree = ast.parse(source)
    node = next(n for n in tree.body if isinstance(n, ast.FunctionDef) and n.name == "compute_person_prototypes")
    namespace = {"np": np}
    exec(compile(ast.Module(body=[node], type_ignores=[]), "clustering_algorithms.py", "exec"), namespace)
    return namespace["compute_person_prototypes"]


def main() -> None:
    compute_person_prototypes = load_prototype_function()
    emb = np.load(CASE / "embeddings.npy")
    ids = json.loads((CASE / "ids.json").read_text(encoding="utf-8"))["person_ids"]
    grouped: dict[int, list[np.ndarray]] = {}
    for i, pid in enumerate(ids):
        if pid is None:
            continue
        vecs = grouped.setdefault(int(pid), [])
        if len(vecs) >= CAP:
            continue
        v = emb[i]
        vecs.append((v / float(np.linalg.norm(v))).astype(np.float32))
    pids, rows = [], []
    for pid, vecs in grouped.items():
        arr = np.vstack(vecs)
        for proto in compute_person_prototypes(arr, min(KMAX, max(1, arr.shape[0] // 4))):
            pids.append(pid)
            rows.append(proto)
    person_ids = np.array(pids, dtype=np.int64)
    matrix = np.vstack(rows).astype(np.float32)
    out: list[int] = []
    for start in range(0, len(emb), 512):
        chunk = emb[start:start + 512].astype(np.float32)
        norms = np.linalg.norm(chunk, axis=1)
        valid = np.isfinite(norms) & (norms > 0)
        assigned = np.full(len(chunk), -1, dtype=np.int64)
        valid_idx = np.flatnonzero(valid)
        sims = (chunk[valid] / norms[valid][:, None]) @ matrix.T
        best_idx = np.argmax(sims, axis=1)
        best = sims[np.arange(len(sims)), best_idx]
        best_person = person_ids[best_idx]
        other = np.where(person_ids[None, :] == best_person[:, None], -np.inf, sims)
        second = np.max(other, axis=1)
        second = np.where(np.isfinite(second), second, -1.0)
        accept = (best >= THRESHOLD) & ((best - second) >= MARGIN)
        assigned[valid_idx[accept]] = best_person[accept]
        out.extend(int(x) for x in assigned)
    (CASE / "matching.json").write_text(json.dumps({"person_ids": pids, "assignments": out, "threshold": THRESHOLD, "margin": MARGIN}), encoding="utf-8")
    print(f"{len(pids)} prototype rows, {sum(1 for x in out if x > 0)} of {len(out)} faces assigned")


if __name__ == "__main__":
    main()
