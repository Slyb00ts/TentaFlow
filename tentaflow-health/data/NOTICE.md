# Where the data in this directory comes from

`hl7v2.json.zst` holds the segments, data types, message structures and HL7 tables of HL7 v2.5.1, v2.6 and v2.7.
It is made by `tools/hl7v2_definitions.py` from hl7apy 1.3.5 (https://pypi.org/project/hl7apy/), under the MIT License:

> Copyright (c) 2012-2018, CRS4
>
> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
> documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
> rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
> persons to whom the Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
> Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
> WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
> COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
> OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

## FHIR R4 (4.0.1)

`fhir-r4.ndjson.zst` holds the definitions, dictionaries, search parameters and concept maps of FHIR R4, without the
HTML of each. It is made by `tools/fhir_definitions.py` from https://hl7.org/fhir/R4/definitions.json.zip.
`fhir-r4-schemas.ndjson.zst` holds the XML Schema, Schematron and JSON Schema files as published, made by
`tools/fhir_schemas.py` from https://hl7.org/fhir/R4/fhir-all-xsd.zip and fhir.schema.json.zip.

HL7 publishes both under Creative Commons "No Rights Reserved" (CC0 1.0). HL7®, FHIR® and the flame design mark are the
registered trademarks of Health Level Seven International.

### What is left out

The codes of LOINC and SNOMED CT, and texts that quote them, are cut out by the same tool. Both have licences of their
own. Where a rule needs one of those codes the program answers "not checked", never "right" and never "wrong". A
dictionary can be read from a file that the hospital has a licence for.

- SNOMED CT: its use needs a licence of SNOMED International or of the national release centre.
- LOINC: free of charge, also in commercial programs, when its contents are not changed, it is not used to make a
  competing standard, and this text goes with it: "This material contains content from LOINC (http://loinc.org). LOINC
  is copyright © 1995 through the current year, Regenstrief Institute, Inc. and the Logical Observation Identifiers Names
  and Codes (LOINC) Committee and is available at no cost under the license at http://loinc.org/license. LOINC® is a
  registered United States trademark of Regenstrief Institute, Inc."

Units of measure (UCUM), languages, and media types are only referred to by their addresses. The list of ISO 4217
currency codes is a list of facts.
