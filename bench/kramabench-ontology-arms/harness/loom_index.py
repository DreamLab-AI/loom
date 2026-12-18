"""Project one Lake's OGDA Ontology into an Ontology Loom scaffold index and prose index.

Every table, column and Concept becomes one class with a natural-language title, because the Loom links a prompt to
classes by the words of their titles. The prose index carries what the 400-character definition cannot: a table's
full description, where its rows start, its columns and the Experience notes anchored to it.

Usage: python scripts/loom_index.py <ontology dir> <out dir>
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from ogda.ontology import OntologyStore  # noqa: E402
from ogda.ossie import ogda_extension  # noqa: E402


def words(name: str) -> str:
    """`StartYear`, `start_year` and `Start Date (X)` all become lower-case words."""
    name = re.sub(r"([a-z0-9])([A-Z])", r"\1 \2", name)
    return " ".join(re.sub(r"[^A-Za-z0-9]+", " ", name).lower().split())


def slug(*parts: str) -> str:
    return "-".join(filter(None, (re.sub(r"[^a-z0-9]+", "-", part.lower()).strip("-") for part in parts)))


def build(ontology_dir: Path) -> tuple[dict, dict]:
    harness = OntologyStore(ontology_dir).load()
    lake = harness.lake_id
    classes: dict[str, dict] = {}
    prose: dict[str, dict] = {}
    notes: dict[str, list[str]] = {}
    for entry in harness.live_experience():
        if not entry.stale:
            for anchor in entry.anchors:
                notes.setdefault(anchor, []).append(f"[{entry.kind}] {entry.text}")
    concept_slug = {c.concept: slug("concept", c.concept) for c in harness.ontology.ontology}
    bound: dict[str, list[str]] = {}  # Concept -> table slugs

    for dataset in harness.semantic_model.datasets:
        ext = ogda_extension(dataset)
        table = slug("table", dataset.name)
        place = ext.path + (f"#{ext.sheet}" if ext.sheet else "")
        binding = harness.binding_of(dataset.name)
        concepts = sorted({entry.concept for entry in binding.binding}) if binding else []
        for concept in concepts:
            bound.setdefault(concept, []).append(table)
        columns = []
        for field in dataset.fields:
            column = slug("column", dataset.name, field.name)
            columns.append(column)
            meaning = (field.description or "").strip()
            classes[column] = {
                "t": words(field.name) or field.name,
                "d": (f"Column {field.expression.sql} of table {dataset.name} (file {place})"
                      f"{', ' + field.datatype if field.datatype else ''}. {meaning}")[:400],
                "dom": lake, "sup": [], "isup": [], "rel": {"partOf": [table]},
            }
            extra = notes.get(f"{dataset.name}.{field.name}")
            if extra:
                prose[column] = {"dfull": classes[column]["d"] + " Notes: " + " ".join(extra)}
        layout = f"header row {ext.header_row}, data from row {ext.start_row}" + (
            f" to row {ext.end_row}" if ext.end_row is not None else "")
        key = f" Primary key: {', '.join(dataset.primary_key)}." if dataset.primary_key else ""
        rows = f" One row is: {binding.rows}." if binding and binding.rows else ""
        head = f"Table {dataset.name}, file {place} ({layout}).{rows}{key}"
        description = (dataset.description or "").strip()
        classes[table] = {
            "t": words(dataset.name) or dataset.name,
            "d": f"{head} {description}"[:400],
            "dom": lake, "sup": [], "isup": [],
            "rel": {key: value for key, value in (("hasPart", columns),
                                                   ("uses", [concept_slug[c] for c in concepts if c in concept_slug]))
                    if value},
        }
        listing = ", ".join(f.expression.sql for f in dataset.fields)
        extra = notes.get(dataset.name, [])
        prose[table] = {"dfull": f"{head} Columns: {listing}."
                                 + (" Notes: " + " ".join(extra) if extra else "") + f" {description}"}

    for concept in harness.ontology.ontology:
        own = concept_slug[concept.concept]
        related = sorted({concept_slug[role.concept] for rel in concept.relationships for role in rel.roles
                          if role.concept in concept_slug and role.concept != concept.concept})
        facts = "; ".join(rel.description or rel.name for rel in concept.relationships)
        description = (concept.description or "").strip()
        identity = f" Identified by {', '.join(concept.identify_by)}." if concept.identify_by else ""
        classes[own] = {
            "t": words(concept.concept),
            "d": f"{description}.{identity}"[:400],
            "dom": lake,
            "sup": [concept_slug[parent] for parent in concept.extends if parent in concept_slug],
            "isup": [],
            "rel": {key: value for key, value in (("relatedTo", related), ("partOf", bound.get(concept.concept, [])))
                    if value},
        }
        extra = notes.get(concept.concept, [])
        if facts or extra:
            prose[own] = {"dfull": f"{description}.{identity} {facts}."
                                   + (" Notes: " + " ".join(extra) if extra else "")}

    index = {"version": 1, "generated": f"ogda:{lake}", "counts": {"classes": len(classes)}, "classes": classes}
    return index, {"pages": prose}


def main() -> None:
    source, out = Path(sys.argv[1]), Path(sys.argv[2])
    index, prose = build(source)
    out.mkdir(parents=True, exist_ok=True)
    (out / "scaffold-index.json").write_text(json.dumps(index, ensure_ascii=False))
    (out / "prose-index.json").write_text(json.dumps(prose, ensure_ascii=False))
    print(f"{index['generated']}: {len(index['classes'])} classes, {len(prose['pages'])} prose pages")


if __name__ == "__main__":
    main()
