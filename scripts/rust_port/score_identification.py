"""Score person clustering against named faces (P3-8 acceptance).

Both sides run this same script on their database after clustering a copy
of a library whose faces were all unassigned first, so the Python and Rust
numbers are measured identically. Plain ``sqlite3``: it reads ``face`` only
and never imports ``app``.

``labels`` is a JSON object ``{face_id: label}``: the named person each
face belonged to before the reset (only faces of named persons).

Per clustered person, the label most of its labelled faces carry is the
person's identity. A labelled face is
- ``correct`` when its person's identity is its own label,
- an ``error`` when it sits in a person whose identity is another label
  (merged into the wrong person),
- ``unassigned`` when clustering and matching left it without a person.
``split`` counts, per label, the persons beyond the first that carry it as
their identity (one person cut into several).

With ``--reference other.json`` (an ``--assignments`` file of another run)
it adds the adjusted Rand index of the two face partitions; an unassigned
face is its own singleton. ``DB`` may also be such an assignments file.

    .venv/Scripts/python -I scripts/rust_port/score_identification.py DB LABELS
        [--assignments OUT.json] [--reference OTHER.json]
"""
from __future__ import annotations

import argparse
import json
import sqlite3
import sys
from collections import Counter, defaultdict
from pathlib import Path


def load_assignments(db: Path) -> dict[int, int | None]:
    if db.suffix == ".json":  # an --assignments file of an earlier run
        return {int(k): v for k, v in json.loads(db.read_text(encoding="utf-8")).items()}
    con = sqlite3.connect(f"file:{db.as_posix()}?mode=ro", uri=True)
    try:
        return {int(i): (None if p is None else int(p)) for i, p in con.execute("SELECT id, person_id FROM face")}
    finally:
        con.close()


def score(assign: dict[int, int | None], labels: dict[int, str]) -> dict:
    by_person: dict[int, Counter] = defaultdict(Counter)
    for face_id, label in labels.items():
        person = assign.get(face_id)
        if person is not None:
            by_person[person][label] += 1
    # most common label; ties go to the smallest label for determinism
    identity = {
        p: min(c.items(), key=lambda kv: (-kv[1], kv[0]))[0] for p, c in by_person.items()
    }
    correct = errors = unassigned = 0
    for face_id, label in labels.items():
        person = assign.get(face_id)
        if person is None:
            unassigned += 1
        elif identity[person] == label:
            correct += 1
        else:
            errors += 1
    persons_per_label = Counter(identity.values())
    persons = {p for p in assign.values() if p is not None}
    return {
        "faces": len(assign),
        "faces_assigned": sum(p is not None for p in assign.values()),
        "persons": len(persons),
        "labelled_faces": len(labels),
        "labels": len(set(labels.values())),
        "correct": correct,
        "errors": errors,
        "unassigned": unassigned,
        "split": sum(n - 1 for n in persons_per_label.values()),
        "labels_found": len(persons_per_label),
    }


def adjusted_rand_index(a: dict[int, int | None], b: dict[int, int | None]) -> float:
    from sklearn.metrics import adjusted_rand_score

    ids = sorted(set(a) & set(b))

    def labels(m: dict[int, int | None]) -> list[str]:
        return [f"p{m[i]}" if m[i] is not None else f"u{i}" for i in ids]

    return float(adjusted_rand_score(labels(a), labels(b)))


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("db", type=Path)
    ap.add_argument("labels", type=Path)
    ap.add_argument("--assignments", type=Path)
    ap.add_argument("--reference", type=Path)
    args = ap.parse_args()
    assign = load_assignments(args.db)
    labels = {int(k): str(v) for k, v in json.loads(args.labels.read_text(encoding="utf-8")).items()}
    out = score(assign, labels)
    if args.assignments:
        args.assignments.write_text(json.dumps({str(k): v for k, v in assign.items()}), encoding="utf-8")
    if args.reference:
        ref = {int(k): v for k, v in json.loads(args.reference.read_text(encoding="utf-8")).items()}
        out["ari_vs_reference"] = adjusted_rand_index(assign, ref)
    json.dump(out, sys.stdout)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main()
