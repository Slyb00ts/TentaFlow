"""Raport dawek z pracowni, wysyłany co rano."""

import tentaflow as tf

LIMIT = tf.ustawienie("prog-dawki", 20)


def wczytaj(od, do):
    """Badania z podanych dni, od najnowszych."""
    return tf.sql(
        "select id, oddzial, dawka from badania where data between ? and ?",
        [od, do],
    )


def przekroczenia(badania):
    """Badania powyżej progu, od największej dawki."""
    wynik = [b for b in badania if b["dawka"] > LIMIT]
    return sorted(wynik, key=lambda b: -b["dawka"])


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
    if not badania:
        return
    tf.mail("fizyk@szpital.example", temat="Raport dawek z wczoraj", tabela=badania)


if __name__ == "__main__":
    wyslij(przekroczenia(wczytaj(tf.wczoraj(), tf.dzis())))
