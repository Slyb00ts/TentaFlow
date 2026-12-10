// =============================================================================
// Plik: mesh/token_coordinator.rs
// Opis: Deterministyczny wybor koordynatora dzierzaw tokenow przez rendezvous
//       hashing (HRW). Kazdy wezel liczy ten sam wynik z tego samego zbioru
//       kandydatow - bez wymiany komunikatow elekcji.
// =============================================================================

/// Deterministyczny wybor koordynatora metoda rendezvous-hash (HRW). Kazdy wezel
/// niezaleznie liczy tego samego zwyciezce z tego samego zbioru kandydatow - brak
/// komunikatow elekcji. Gdy zbior sie zmienia, zwyciezca deterministycznie
/// "re-kolapsuje" do nowego.
///
/// Wynik = kandydat o maksymalnym `blake3("{role_key}|{candidate}")`. Hash
/// porownujemy jako 32-bajtowa tablice big-endian; remis (teoretycznie niemozliwy
/// dla blake3, ale gwarantuje pelny determinizm) rozstrzyga `node_id` leksykalnie.
/// Pusty zbior → `None`. Wywolujacy podaje `role_key = format!("token-coord|{org_id}")`.
pub fn elect_coordinator(role_key: &str, candidates: &[String]) -> Option<String> {
    let mut best: Option<(&str, [u8; 32])> = None;
    for candidate in candidates {
        let score = *blake3::hash(format!("{role_key}|{candidate}").as_bytes()).as_bytes();
        let take = match best {
            None => true,
            Some((best_id, best_score)) => match score.cmp(&best_score) {
                std::cmp::Ordering::Greater => true,
                // Remis po hashu rozstrzygamy leksykalnie po node_id - total order.
                std::cmp::Ordering::Equal => candidate.as_str() > best_id,
                std::cmp::Ordering::Less => false,
            },
        };
        if take {
            best = Some((candidate.as_str(), score));
        }
    }
    best.map(|(id, _)| id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nodes(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn deterministic_regardless_of_order() {
        let role = "token-coord|org-1";
        let ordered = nodes(&["node-a", "node-b", "node-c", "node-d", "node-e"]);
        let winner = elect_coordinator(role, &ordered).unwrap();

        // Powtarzalnosc: te same wejscia → ten sam wynik.
        for _ in 0..5 {
            assert_eq!(elect_coordinator(role, &ordered), Some(winner.clone()));
        }

        // Niezaleznosc od kolejnosci: kazda permutacja daje tego samego zwyciezce.
        let permutations = [
            nodes(&["node-e", "node-d", "node-c", "node-b", "node-a"]),
            nodes(&["node-c", "node-a", "node-e", "node-b", "node-d"]),
            nodes(&["node-b", "node-e", "node-a", "node-d", "node-c"]),
        ];
        for perm in &permutations {
            assert_eq!(elect_coordinator(role, perm), Some(winner.clone()));
        }
    }
}
