"""What append.py decides before Spark reads a row: how to read the file and
which column of it fills which column of the table.

    python3 -m unittest tentaflow-containers/tools/docker/tables/append_test.py

Spark is not needed; the rest of the job is tried with the containers.
"""

import os
import sys
import tempfile
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

from append import Refused, encoding_of, in_utf8, matched, separator  # noqa: E402

TABLE = ["data", "pacjent", "rodzaj", "dawka_mGy", "czas_min", "lekarz"]


class HowTheFileIsRead(unittest.TestCase):
    def test_the_separator_is_the_one_the_first_line_has_most_of(self):
        self.assertEqual(separator("data;pacjent;dawka\n2026-12-24;P-01130;18,4\n"), ";")
        self.assertEqual(separator("data,pacjent,dawka\n2026-12-24,P-01130,18.4\n"), ",")
        self.assertEqual(separator("data\tpacjent\n2026-12-24\tP-01130\n"), "\t")
        self.assertEqual(separator("data|pacjent\n"), "|")

    def test_a_separator_inside_quotes_does_not_count(self):
        self.assertEqual(separator('"dawka; mGy","opis; krótki",data\n'), ",")

    def test_one_column_is_read_with_a_comma(self):
        self.assertEqual(separator("pacjent\nP-01130\n"), ",")
        self.assertEqual(separator(""), ",")

    def test_text_that_is_not_utf8_is_read_as_windows_1250(self):
        polish = "lekarz;opis\ndr K. Wójcik;żółć\n"
        self.assertEqual(encoding_of(polish.encode("utf-8")), "UTF-8")
        self.assertEqual(encoding_of(polish.encode("cp1250")), "windows-1250")

    def test_a_letter_cut_at_the_end_of_the_sample_is_still_utf8(self):
        cut = "dr K. Wójcik;ż".encode("utf-8")[:-1]
        self.assertEqual(encoding_of(cut), "UTF-8")

    def test_a_file_in_windows_1250_reaches_spark_in_utf8_beside_it(self):
        # Spark 4 reads CSV in UTF-8 and a few others, not in windows-1250.
        with tempfile.TemporaryDirectory() as job:
            os.mkdir(os.path.join(job, "work"))
            source = os.path.join(job, "source.csv")
            polish = "lekarz;opis\r\ndr K. Wójcik;żółć\r\n"
            with open(source, "wb") as f:
                f.write(polish.encode("cp1250"))
            given = in_utf8(source, "windows-1250")
            self.assertEqual(os.path.dirname(given), os.path.join(job, "work"))
            with open(given, "rb") as f:
                self.assertEqual(f.read(), polish.encode("utf-8"))
            # A byte windows-1250 has no letter for is shown as not readable.
            with open(source, "wb") as f:
                f.write(b"opis\n\x81\n")
            with open(in_utf8(source, "windows-1250"), encoding="utf-8") as f:
                self.assertEqual(f.read(), "opis\n\ufffd\n")


class WhichColumnFillsWhich(unittest.TestCase):
    def test_names_meet_whatever_the_case_of_the_letters(self):
        pairs = matched(["Pacjent", " DATA ", "dawka_mgy"], TABLE, header=True)
        self.assertEqual(
            pairs,
            [
                ("data", " DATA "),
                ("pacjent", "Pacjent"),
                ("rodzaj", None),
                ("dawka_mGy", "dawka_mgy"),
                ("czas_min", None),
                ("lekarz", None),
            ],
        )

    def test_a_column_the_table_does_not_have_stops_the_job(self):
        with self.assertRaises(Refused) as said:
            matched(["data", "lekarz_id"], TABLE, header=True)
        self.assertEqual(said.exception.code, "extra_column")
        self.assertEqual(said.exception.params, {"column": "lekarz_id"})

    def test_two_columns_of_one_name_stop_the_job(self):
        with self.assertRaises(Refused) as said:
            matched(["data", "Data"], TABLE, header=True)
        self.assertEqual(said.exception.code, "twice_named")
        self.assertEqual(said.exception.params, {"column": "Data"})

    def test_a_column_without_a_name_stops_the_job(self):
        with self.assertRaises(Refused) as said:
            matched(["data", "  "], TABLE, header=True)
        self.assertEqual(said.exception.code, "unnamed_column")
        self.assertEqual(said.exception.params, {"position": "2"})

    def test_without_names_the_columns_go_in_their_order(self):
        pairs = matched(["_c0", "_c1"], TABLE, header=False)
        self.assertEqual(pairs[:3], [("data", "_c0"), ("pacjent", "_c1"), ("rodzaj", None)])

    def test_without_names_more_columns_than_the_table_has_stop_the_job(self):
        with self.assertRaises(Refused) as said:
            matched([f"_c{i}" for i in range(7)], TABLE, header=False)
        self.assertEqual(said.exception.code, "too_many_columns")
        self.assertEqual(said.exception.params, {"columns": "7", "most": "6"})


if __name__ == "__main__":
    unittest.main()
