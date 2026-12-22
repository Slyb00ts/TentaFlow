# ============ File: pomiar-sql.py - Time the actual scoped graph SQL on synthetic SQLite documents ============

import json
import re
import sqlite3
import statistics
import tempfile
import time
from contextlib import closing
from pathlib import Path

SRC = Path(__file__).resolve().parents[3] / "tentaflow-core" / "src"
READER = (SRC / "addon/knowledge/reader.rs").read_text()
GRAPH = (SRC / "addon/knowledge/graph.rs").read_text()
STORE = (SRC / "services/tentagraf/store.rs").read_text()


def statement(text, start):
    """Read the SQL used by Core, including Rust string continuations."""
    i = text.index('"' + start) + 1
    return text[i:text.index('"', i)].replace("\\\n", " ")


def populate(db, padding):
    addon = SRC / "services/knowledge"
    source = (addon / "addon_source.rs").read_text()
    index = (addon / "addon_index.rs").read_text()
    schema = (SRC / "services/tentagraf/schema.rs").read_text()
    graph = schema.split("pub const SCHEMA_V1: &str =", 1)[1].split('"', 2)[1]
    db.execute("PRAGMA foreign_keys=ON")
    db.executescript(statement(source, "CREATE TABLE IF NOT EXISTS kn_text_documents"))
    db.executescript(statement(index, "CREATE TABLE kn_scan"))
    db.executescript(graph.replace("REFERENCES source_files(file_id)", "REFERENCES kn_text_documents(doc_id)"))
    db.executescript(statement(schema, "CREATE TABLE tg_openie_cache"))
    db.executescript("""
        INSERT INTO kn_acl_classes(readers) VALUES ('["user:a"]'),('["user:b"]');
        WITH RECURSIVE seq(id) AS (SELECT 1 UNION ALL SELECT id+1 FROM seq WHERE id < 20000)
        INSERT INTO kn_text_documents SELECT id,'doc'||id,CASE WHEN id<=10000 THEN 'a' ELSE 'b' END FROM seq;
        INSERT INTO kn_access SELECT id,1+(id>10000) FROM kn_text_documents;
        INSERT INTO kn_ready SELECT id,zeroblob(32),class,'model',1,id<>3 FROM kn_access;
        INSERT INTO tg_documents(doc_id,status) SELECT doc_id,'ready' FROM kn_text_documents;
        INSERT INTO tg_entities VALUES ('hub','atlas','ATLAS!',zeroblob(2048));
        INSERT INTO tg_entities SELECT 'e'||doc_id,doc_id,doc_id,zeroblob(2048) FROM kn_text_documents;
    """)
    db.execute("""
        INSERT INTO tg_passages SELECT id,doc_id,0,
          (CASE owner WHEN 'a' THEN 'Atlas' ELSE 'ATLAS!' END)||' supports '||doc_id||?,
          'sha'||id,zeroblob(2048),'ok','x' FROM kn_text_documents
    """, (padding,))
    db.executescript("""
        INSERT INTO tg_passage_entities SELECT id,'hub' FROM kn_text_documents;
        INSERT INTO tg_passage_entities SELECT id,'e'||doc_id FROM kn_text_documents;
        INSERT INTO tg_facts SELECT 'f'||doc_id,'hub','supports','e'||doc_id,'atlas supports '||doc_id,zeroblob(2048)
          FROM kn_text_documents;
        INSERT INTO tg_fact_passages SELECT 'f'||doc_id,id FROM kn_text_documents;
        INSERT INTO tg_synonyms VALUES ('edoc2','edoc3',0.9),('edoc1','edoc2',0.8),('edoc1','edoc19000',0.95);
    """)


def measure(db, count):
    # Keep one read transaction through the TEMP views and all their consumers.
    start = time.perf_counter()
    db.execute("BEGIN")
    db.execute(statement(READER, "CREATE TEMP TABLE visible_docs"))
    ids = json.dumps([f"doc{i+1}" for i in range(count)])
    db.execute(statement(READER, "INSERT INTO visible_docs"), (ids,))
    for sql in statement(READER, "CREATE TEMP VIEW tg_passages AS").split(";"):
        if sql.strip():
            db.execute(sql)
    elapsed = {"prepare": time.perf_counter() - start}
    checks = [
        ("facts", STORE, "SELECT f.subject_id, s.display_name", 1),
        ("passages", STORE, "SELECT passage_id, doc_id, chunk_index", 1),
        ("mentions", STORE, "SELECT passage_id, entity_id FROM tg_passage_entities", 2),
        ("pairs", STORE, "SELECT min(f.subject_id", 1),
        ("synonyms", STORE, "SELECT entity_a, entity_b, score FROM tg_synonyms", 0),
        ("labels", GRAPH, "SELECT p.doc_id,e.entity_id", 2),
        ("restricted", re.sub(r"\s+", " ", READER), "SELECT EXISTS( SELECT 1 FROM kn_access a", 0),
    ]
    for name, source, prefix, factor in checks:
        sql = statement(source, prefix)
        args = ("[1]",) if name == "restricted" else ()
        start = time.perf_counter()
        rows = db.execute(sql, args).fetchall()
        elapsed[name] = time.perf_counter() - start
        if factor:
            assert len(rows) == (count - 1) * factor
        if name == "facts":
            assert all(row[1] == "Atlas" for row in rows)
        elif name == "labels":
            assert all(row[2] != "ATLAS!" for row in rows)
        elif name == "synonyms":
            assert rows == [("edoc1", "edoc2", 0.8)]
        elif name == "restricted":
            assert rows == [(int(count < 10000),)]
        del rows
    return elapsed


if __name__ == "__main__":
    print("SQLite", sqlite3.sqlite_version)
    for padding in ("", " words" * 640):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "knowledge.db"
            with closing(sqlite3.connect(path)) as db:
                populate(db, padding)
            for count in (10, 10000):
                samples = []
                for _ in range(3):
                    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
                        samples.append(measure(db, count))
                medians = {k: round(statistics.median(row[k] for row in samples) * 1000, 2) for k in samples[0]}
                print(json.dumps({"extra_bytes": len(padding), "visible": count, "median_ms": medians}))
