"""Adds the rows of one CSV or Parquet file to a table of "Tabele i zapytania".

TentaFlow writes this file beside the settings of Spark and runs it in the
`jobs` container with `spark-submit` (tentaflow-tables/src/jobs.rs). Nobody else
gives Spark anything to run: its key reaches every table. The file lies in a
directory of this job alone. One line on the standard output says how it ended:

    TABLES-JOB {"added": 12052, "rows": 48210}
    TABLES-JOB {"refused": "extra_column", "column": "lekarz_id"}

The columns of the file meet the columns of the table by name, whatever the case
of the letters; without names in the first line, in their order. A column of the
table the file does not have stays empty. A column of the file the table does
not have, a value that does not fit its column, or a required column left empty
stops the job before anything is written. The rows go in as one commit of
Iceberg: a failure leaves the table as it was.
"""

import argparse
import json
import sys

MARK = "TABLES-JOB "
# A refusal of the file, as opposed to a failure of the job.
REFUSED = 3
SEPARATORS = [";", ",", "\t", "|"]
# Enough of the beginning of a file to see how it is written.
SAMPLE = 64 * 1024
# A value shown back to the person who sent the file.
EXAMPLE_LETTERS = 40


class Refused(Exception):
    def __init__(self, code, **params):
        super().__init__(code)
        self.code = code
        self.params = {k: str(v) for k, v in params.items()}


def say(**what):
    print(MARK + json.dumps(what, ensure_ascii=False), flush=True)


def separator(head):
    raise NotImplementedError


def encoding_of(sample):
    raise NotImplementedError


def matched(file_columns, table_columns, header):
    raise NotImplementedError


def main():
    raise NotImplementedError


if __name__ == "__main__":
    main()
