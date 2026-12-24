#!/usr/bin/env python3
"""Packs the official schemas of FHIR R4 into data/fhir-r4-schemas.ndjson, one file a line.

usage: python3 -I fhir_schemas.py <unpacked fhir-all-xsd.zip> <fhir.schema.json> <output.ndjson>
then:  zstd --ultra -22 --long=27 --rm <output.ndjson>

Sources: https://hl7.org/fhir/R4/fhir-all-xsd.zip and fhir.schema.json.zip (4.0.1, CC0-1.0).
The files are kept as published: XML Schema, Schematron and JSON Schema.
"""

import json
import pathlib
import sys


def main(schemas, json_schema, output):
    files = sorted(pathlib.Path(schemas).iterdir()) + [pathlib.Path(json_schema)]
    with open(output, "w", encoding="utf-8", newline="\n") as out:
        for file in files:
            text = file.read_bytes().decode("utf-8")
            line = json.dumps({"name": file.name, "text": text}, ensure_ascii=False)
            out.write(line + "\n")


main(*sys.argv[1:])
