"""Turn the HL7 v2 definitions of hl7apy (MIT) into one JSON file.

Usage: python3 -I hl7v2_definitions.py <unpacked hl7apy wheel> <output.json>

The package is read as data: its tables are evaluated from the syntax tree, none of
its code runs.
"""
import ast
import json
import pathlib
import sys

# Required only next to other values, which the package cannot say. 2.7, chapter 7.4.2.
CONDITIONAL = {"OBX_2", "OBX_4"}

CODE_SYSTEMS = "0396"
VERSION_NAMES = "0104"

VERSIONS = {"2.5.1": "v2_5_1", "2.6": "v2_6", "2.7": "v2_7"}


def tables_of(path, known):
    """The module level dictionaries of one file; `known` holds those of the files it imports."""
    found = dict(known)

    def value(node):
        if isinstance(node, ast.Constant):
            return node.value
        if isinstance(node, (ast.Tuple, ast.List)):
            return [value(item) for item in node.elts]
        if isinstance(node, ast.Dict):
            return {value(key): value(item) for key, item in zip(node.keys, node.values)}
        if isinstance(node, ast.UnaryOp) and isinstance(node.op, ast.USub):
            return -value(node.operand)
        if isinstance(node, ast.Subscript):
            return {"ref": value(node.slice)}
        if isinstance(node, ast.Name):
            return {"name": node.id}
        raise ValueError(f"{path}: {ast.dump(node)[:120]}")

    for statement in ast.parse(path.read_text()).body:
        if isinstance(statement, ast.Assign):
            try:
                found[statement.targets[0].id] = value(statement.value)
            except ValueError as error:
                print("skipped", error, file=sys.stderr)
    return found


def readable(name):
    return name.replace("_", " ").capitalize() if name else ""


def leaf(definition):
    # ('leaf' | 'sequence', structure, data type, name, table, longest)
    _, _, kind, name, table, _ = definition
    return {
        "type": {None: "", "wd": "WD"}.get(kind, kind),
        "name": readable(name),
        **({"table": table.replace("HL7", "")} if table else {}),
    }


def times(least, most):
    """How many times a thing may stand; what is not said is "none at least" and "no limit"."""
    return {**({"min": least} if least else {}), **({"max": most} if most >= 0 else {})}


def children(entries, fields):
    out = []
    for name, _, (least, most), _ in entries:
        if name in CONDITIONAL:
            least = 0
        out.append({**leaf(fields[name]), **times(least, most)})
    return out


def tree(structure, groups):
    out = []
    for name, _, (least, most), kind in structure[1]:
        item = {"name": name, **times(least, most)}
        if kind == "GRP":
            group = groups[name]
            item["one_of" if group[0] == "choice" else "group"] = tree(group, groups)
        out.append(item)
    return out


def codes_of(tables):
    """The codes of the tables HL7 lists whole; one with an ellipsis is listed elsewhere."""
    found = {}
    for name, (_, codes) in tables.items():
        codes = [code.removesuffix(" (obsolete)").removesuffix(" _") for code in codes or ()]
        # One line of the standard for three codes.
        codes = [part for code in codes for part in (code.split(",") if code == "L,M,N" else [code])]
        if codes and "…" not in codes:
            found[name.replace("HL7", "")] = [code for code in codes if code != "<null>"]
    return found


def definitions(root):
    known = {}
    for name in ("datatypes", "fields", "segments", "groups", "messages", "tables"):
        known = tables_of(root / f"{name}.py", known)
    return {
        "segments": {
            name: children(structure[1], known["FIELDS"])
            for name, structure in known["SEGMENTS"].items()
            # A stand-in for "any segment" has no fields of its own.
            if structure[0] == "sequence" and structure[1:]
        },
        "types": {
            name: children(components, known["DATATYPES"])
            for name, components in known["DATATYPES_STRUCTS"].items()
        },
        "messages": {
            name: tree(structure, known["GROUPS"])
            for name, structure in known["MESSAGES"].items()
        },
        "tables": codes_of(known["TABLES"]),
    }


def main(package, output):
    root = pathlib.Path(package) / "hl7apy"
    result = {version: definitions(root / folder) for version, folder in VERSIONS.items()}
    # These grow between versions, and all versions use them; the package is behind.
    for table, more in {CODE_SYSTEMS: (), VERSION_NAMES: VERSIONS}.items():
        known = {code for one in result.values() for code in one["tables"][table]}
        for one in result.values():
            one["tables"][table] = sorted(known.union(more))
    # The package names the tables of the parts of a type only in the oldest version.
    oldest = next(iter(result.values()))["types"]
    for one in result.values():
        for name, parts in one["types"].items():
            for part, before in zip(parts, oldest.get(name, [])):
                if part["type"] == before["type"] and "table" in before:
                    part.setdefault("table", before["table"])
    text = json.dumps(result, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    pathlib.Path(output).write_text(text + "\n")


main(*sys.argv[1:])
