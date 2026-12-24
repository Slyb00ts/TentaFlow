"""Raport dawek z pracowni, wysyłany co rano."""

import tentaflow as tf

LIMIT = 20


def wczytaj(od, do):
    """Badania z podanych dni, od najnowszych."""
    return tf.sql(
        "select id, oddzial, dawka from badania where data between ? and ?",
        [od, do],
    )


def przekroczenia(badania):
    wynik = []
    for b in badania:
        if b["dawka"] > LIMIT:
            wynik.append(b)
    return wynik


def oddzial_1(badania):
    return [b for b in badania if b["oddzial"] == 1]


def oddzial_2(badania):
    return [b for b in badania if b["oddzial"] == 2]


def oddzial_3(badania):
    return [b for b in badania if b["oddzial"] == 3]


def oddzial_4(badania):
    return [b for b in badania if b["oddzial"] == 4]


def oddzial_5(badania):
    return [b for b in badania if b["oddzial"] == 5]


def oddzial_6(badania):
    return [b for b in badania if b["oddzial"] == 6]


def oddzial_7(badania):
    return [b for b in badania if b["oddzial"] == 7]


def oddzial_8(badania):
    return [b for b in badania if b["oddzial"] == 8]


def oddzial_9(badania):
    return [b for b in badania if b["oddzial"] == 9]


def oddzial_10(badania):
    return [b for b in badania if b["oddzial"] == 10]


def oddzial_11(badania):
    return [b for b in badania if b["oddzial"] == 11]


def wyslij(badania):
    tf.mail("fizyk@szpital.example", temat="Raport dawek", tabela=badania)


def test():
    print(wczytaj("2026-12-01", "2026-12-02"))


if __name__ == "__main__":
    wyslij(przekroczenia(wczytaj(tf.wczoraj(), tf.dzis())))
