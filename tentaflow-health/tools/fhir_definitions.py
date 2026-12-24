#!/usr/bin/env python3
"""Packs the official definitions of FHIR R4 into data/fhir-r4.ndjson, one resource a line.

usage: python3 -I fhir_definitions.py <unpacked definitions.json.zip> <output.ndjson>
then:  zstd --ultra -22 --long=27 --rm <output.ndjson>

Source: https://hl7.org/fhir/R4/definitions.json.zip (4.0.1, CC0-1.0).

The narrative (HTML) of every resource is dropped. The codes of LOINC and SNOMED CT are
dropped as well: those two have licences of their own. Where a rule needed one of them a
marker stays, the standard data-absent-reason `masked`, and the program answers "not
checked" there instead of calling the resource wrong.
"""

import json
import re
import sys

FILES = [
    "profiles-types.json", "profiles-resources.json", "profiles-others.json",
    "extension-definitions.json", "valuesets.json", "v3-codesystems.json", "v2-tables.json",
    "search-parameters.json", "conceptmaps.json",
]
LOINC, SNOMED = "http://loinc.org", "http://snomed.info/sct"
MASKED = {"extension": [{
    "url": "http://hl7.org/fhir/StructureDefinition/data-absent-reason", "valueCode": "masked",
}]}
LOINC_CODE = re.compile(r"\b\d{1,5}-\d\b")
SNOMED_CODE = re.compile(r"\b\d{6,18}\b")
LEFT_OUT = "Left out: this text quotes codes of LOINC or SNOMED CT."


def is_licensed(system):
    return isinstance(system, str) and system.startswith((LOINC, "http://snomed.info/"))


def quotes_codes(text):
    return (re.search("loinc", text, re.I) and LOINC_CODE.search(text)
            or re.search("snomed|sctid", text, re.I) and SNOMED_CODE.search(text))


def cut_value_set(resource):
    compose = resource.get("compose", {})
    for part in compose.get("include", []) + compose.get("exclude", []):
        if is_licensed(part.get("system")):
            part.pop("version", None)
            if part.pop("concept", None) or part.pop("filter", None):
                part.update(MASKED)
                part.pop("filter", None)

    def keep(entries):
        for entry in entries:
            if "contains" in entry:
                entry["contains"] = keep(entry["contains"])
        return [entry for entry in entries if not is_licensed(entry.get("system"))]

    expansion = resource.get("expansion", {})
    if "contains" in expansion:
        before = json.dumps(expansion["contains"])
        expansion["contains"] = keep(expansion["contains"])
        if json.dumps(expansion["contains"]) != before:
            del resource["expansion"]


def cut_fixed(element, systems):
    """A code demanded by a profile, given whole or as the part of a coding."""
    for key in [key for key in element if key.startswith(("fixed", "pattern"))]:
        value = element[key]
        codings = value.get("coding", [value]) if isinstance(value, dict) else []
        for coding in codings:
            if is_licensed(coding.get("system")):
                coding.pop("code", None)
                coding.pop("display", None)
                coding["_code"] = MASKED
        parent, _, last = element["id"].rpartition(".")
        if last == "code" and is_licensed(systems.get(parent)):
            del element[key]
            element["_" + key] = MASKED


def cut_structure(resource):
    for view in ("snapshot", "differential"):
        elements = resource.get(view, {}).get("element", [])
        systems = {}
        for element in elements:
            parent, _, last = element["id"].rpartition(".")
            if last == "system" and "fixedUri" in element:
                systems[parent] = element["fixedUri"]
        for element in elements:
            cut_fixed(element, systems)
            licensed = {m["identity"] for m in resource.get("mapping", [])
                        if is_licensed(m.get("uri"))}
            mapping = [m for m in element.get("mapping", [])
                       if m["identity"] not in licensed and not quotes_codes(m.get("map", ""))]
            if mapping:
                element["mapping"] = mapping
            else:
                element.pop("mapping", None)
            element.pop("example", None)


def cut_concept_map(resource):
    for group in resource.get("group", []):
        for element in group.get("element", []):
            for target in element.get("target", []):
                product = [p for p in target.get("product", []) if not is_licensed(p.get("system"))]
                target.pop("product", None)
                if product:
                    target["product"] = product
    if any(is_licensed(group.get(side)) for group in resource.get("group", [])
           for side in ("source", "target")):
        resource["group"] = [group for group in resource["group"]
                             if not is_licensed(group.get("source"))
                             and not is_licensed(group.get("target"))]


def cut_concepts(concepts):
    for concept in concepts:
        extension = [e for e in concept.get("extension", [])
                     if not is_licensed(e.get("valueCoding", {}).get("system"))]
        concept.pop("extension", None)
        if extension:
            concept["extension"] = extension
        cut_concepts(concept.get("concept", []))


def cut_texts(value):
    if isinstance(value, dict):
        if is_licensed(value.get("system")) and "code" in value:
            return {"system": value["system"]}
        return {key: cut_texts(part) for key, part in value.items()}
    if isinstance(value, list):
        return [cut_texts(part) for part in value]
    if isinstance(value, str) and quotes_codes(value):
        return "http://snomed.info/sct" if value.startswith("http://snomed.info/") else LEFT_OUT
    return value


def main(source, output):
    seen = set()
    with open(output, "w", encoding="utf-8", newline="\n") as out:
        for name in FILES:
            with open(f"{source}/{name}", encoding="utf-8") as file:
                bundle = json.load(file)
            for resource in (entry["resource"] for entry in bundle["entry"]):
                key = (resource["resourceType"], resource.get("url") or resource["id"])
                if key in seen:
                    continue
                seen.add(key)
                resource.pop("text", None)
                {"ValueSet": cut_value_set, "StructureDefinition": cut_structure,
                 "ConceptMap": cut_concept_map}.get(key[0], lambda _: None)(resource)
                cut_concepts(resource.get("concept", []))
                line = json.dumps(cut_texts(resource), ensure_ascii=False, separators=(",", ":"))
                out.write(line + "\n")


main(*sys.argv[1:])
