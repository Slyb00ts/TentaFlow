// =============================================================================
// Plik: flow_engine/validation.rs
// Opis: Walidacja semantyczna FlowDefinition (plan v4.2). Single source of
//       truth dla reguł flow - wołane z `CompiledFlow::compile` (defense in
//       depth dla load z DB) i z `dispatch/handlers.rs` save flow.
//       Reguły:
//         R1. każdy edge.from / edge.to wskazuje na istniejący node
//         R2. każdy node ma adapter w registry
//         R3. edge.from_port ∈ output_ports producenta;
//             edge.to_port ∈ input_ports konsumenta
//         R4. strict 1-input-edge dla każdego non-entry node'a
//         R5. dokładnie jeden węzeł-entry; entry ∈ {`trigger`,
//             `on_subagent_complete`, `bus_consume`} - request-driven XOR
//             event-driven (sub-agent) XOR event-driven (bus) flow
//         R6. condition edges (from_port "true"/"false") tylko z node'a
//             "condition"
//         R7. streaming end-shape - edge `from_port="stream"` musi prowadzić
//             do node'a "output" z config.mode="stream". Head łańcucha musi być
//             zarejestrowanym `StreamProducerAdapter` (§3.11 B - nie zakładamy
//             już LLM). Co najwyżej jedna gałąź streaming na node (poza output).
//         R8. edge.data_type zgodny z portem producenta i konsumenta
//         R10. każda zmienna docelowa `output_mapping` node'a musi być
//             zadeklarowana w sekcji `variables` flow (§3.12). Brak sekcji =
//             zero dozwolonych zmiennych → output_mapping do czegokolwiek błąd.
//         R11. integralność inline loop-region: krawędź `loop_back` spina
//             DOKŁADNIE jeden region (oba końce w tym samym `FlowNode.region`),
//             region ma jedno wejście i jedno wyjście, a budżet iteracji mieści
//             się w twardym limicie.
//
//       R9 (zgodność typu artefaktu konsument ↔ producent) NIE ISTNIEJE -
//       `node_adapter.rs` deklaruje `produced_artifacts`/`consumed_artifact_types`
//       jako dokumentację i odkłada regułę na Etap 3. Realny zestaw to
//       R1–R8 + R10 + R11; "R1–R11" w opisach jest skrótem, nie stanem.
// =============================================================================

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::flow_engine::node_adapter::AdapterRegistry;
use crate::flow_engine::types::{FlowDataType, FlowDefinition};

/// Blocks removed from the platform and what took their place.
const RETIRED_NODE_TYPES: &[(&str, &str)] = &[
    ("graph_extract", "replaced by TentaGraf: tentagraf_openie and tentagraf_build"),
    ("graph_conflicts", "TentaGraf keeps conflicting facts side by side"),
    ("graph_fact_vectors", "TentaGraf stores fact vectors itself"),
];

#[derive(Debug, Clone)]
pub enum FlowValidationError {
    InvalidActivityResult {
        detail: String,
    },
    UnknownNode {
        edge_endpoint: &'static str,
        node_id: String,
    },
    UnknownAdapter {
        node_id: String,
        node_type: String,
    },
    /// A block the platform no longer has, in a flow edited before it was
    /// removed. Told apart from a typo so the owner learns what replaced it and
    /// that the factory version of a platform flow already uses it.
    RetiredAdapter {
        node_id: String,
        node_type: String,
        replacement: &'static str,
    },
    InvalidOutputPort {
        node_id: String,
        node_type: String,
        port: String,
        available: Vec<String>,
    },
    InvalidInputPort {
        node_id: String,
        node_type: String,
        port: String,
        available: Vec<String>,
    },
    MultipleInputs {
        node_id: String,
        actual: usize,
    },
    /// R5: a flow must have exactly one entry node, where an entry is either a
    /// `trigger` (request-driven), an `on_subagent_complete` (event-driven,
    /// sub-agent completion), or a `bus_consume` (event-driven, TentaBus record).
    EntryNodeCount {
        actual: usize,
    },
    ConditionEdgeFromNonCondition {
        node_id: String,
        node_type: String,
        port: String,
    },
    StreamingNotToOutput {
        from_node: String,
        to_node: String,
    },
    StreamingOutputModeMismatch {
        node_id: String,
        actual: String,
    },
    MultipleStreamingBranches {
        count: usize,
    },
    /// R8: edge.data_type vs producent/konsument port_type.
    EdgeTypeMismatch {
        edge_id: String,
        side: &'static str,
        edge_type: FlowDataType,
        port_type: FlowDataType,
    },
    /// R8: producent.output_port_type vs konsument.input_port_type - oba
    /// konkretne typy, niekompatybilne.
    EdgePortTypesMismatch {
        from_node: String,
        from_port: String,
        from_type: FlowDataType,
        to_node: String,
        to_port: String,
        to_type: FlowDataType,
    },
    /// R10: `output_mapping` zapisuje do zmiennej spoza sekcji `variables`.
    UndeclaredVariableTarget {
        node_id: String,
        variable: String,
    },
    /// R10: deklaracja `input_mapping`/`output_mapping` nie jest obiektem
    /// {klucz: "<CEL>"} albo wartość nie jest stringiem.
    MalformedMapping {
        node_id: String,
        mapping: &'static str,
        detail: String,
    },
    /// R7 (§3.11 B): head of a stream chain (`from_port="stream"` producer)
    /// has no registered `StreamProducerAdapter`.
    StreamProducerNotRegistered {
        node_id: String,
        node_type: String,
    },
    /// R7 (§3.12): a stream-producing node declares io-mapping. The streaming
    /// dispatch path drives the producer directly (no executor overlay), so
    /// `input_mapping`/`output_mapping` would silently no-op while the same
    /// flow's blocking path applies them - rejected to keep the two paths
    /// from diverging.
    StreamProducerWithIoMapping {
        node_id: String,
        node_type: String,
        mapping: &'static str,
    },
    /// R11: an inline loop region is structurally malformed. `detail` carries
    /// the specific breach (entry/exit count, boundary crossing, back-edge span,
    /// iteration cap) for the editor.
    InvalidLoopRegion {
        region_id: String,
        detail: String,
    },
    /// R11: a `loop_back` edge whose two endpoints do not sit in ONE region.
    /// The kind is not a label but an exemption - it takes the edge out of the
    /// R4 in-degree count, out of the toposort and out of the executor's input
    /// collection - so an unregioned back edge would be an invisible edge: a
    /// second forward input smuggled past R4, and (via R7's region-exit list) a
    /// waiver of `StreamProducerNotRegistered` for its source.
    LoopBackOutsideRegion {
        from_node: String,
        from_region: Option<String>,
        to_node: String,
        to_region: Option<String>,
    },
    /// plan-app-platform §3.3 save-time validation: a `bus_consume`/
    /// `bus_publish`/`bus_transform` node's `instance_id` names a TentaBus
    /// instance that is not installed. Only raised for a syntactically
    /// well-formed id absent from the caller's installed set - a missing or
    /// malformed `instance_id` is each node's own required-field error, not
    /// this one (see `validate_bus_instances`'s doc).
    UnknownBusInstance {
        node_id: String,
        node_type: String,
        instance_id: String,
    },
    /// plan-app-platform §3.3 save-time validation: a `bus_*` node carries an
    /// `instance_id` key that is present but EMPTY (or whitespace). Distinct
    /// from `UnknownBusInstance` because it is the overwhelmingly common
    /// case, not an exotic one: `db::seed`'s flow-node palette ships
    /// `"instance_id":""` as the default config for all three `bus_*` nodes,
    /// so every freshly dragged node starts here. Reporting it as "names
    /// TentaBus instance '', which is not installed" sent the author looking
    /// for a missing installation instead of an unfilled field.
    MissingBusInstance {
        node_id: String,
        node_type: String,
    },
    /// plan-app-platform §3.3 save-time validation: the flow names at least
    /// one `bus_*` instance, but the installed-instance list itself could
    /// not be read (DB error). `FlowDispatcher::validate_flow` fails CLOSED
    /// on this (same posture as `dispatch::app_gate`'s own DB lookups) -
    /// distinct from `UnknownBusInstance` so the surfaced message tells the
    /// user the LOOKUP failed, not that their instance id is wrong; a flow
    /// with no `bus_*` node is never affected (see `flow_references_a_bus_
    /// instance`, which the DB-aware caller checks before ever querying).
    BusInstanceLookupFailed,
}

impl fmt::Display for FlowValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidActivityResult { detail } => write!(f, "invalid activity result: {detail}"),
            Self::UnknownNode {
                edge_endpoint,
                node_id,
            } => write!(
                f,
                "edge {edge_endpoint} references unknown node '{node_id}'"
            ),
            Self::UnknownAdapter { node_id, node_type } => write!(
                f,
                "node '{node_id}' uses unregistered adapter type '{node_type}'"
            ),
            Self::RetiredAdapter {
                node_id,
                node_type,
                replacement,
            } => write!(
                f,
                "node '{node_id}' uses the block '{node_type}', which was removed ({replacement}); \
                 a platform flow gets its factory graph back under Flows: select the flow and \
                 choose \"Restore factory version\" (the current graph stays in its version \
                 history); in any other flow delete the block, and for the knowledge graph \
                 connect tentagraf_openie and then tentagraf_build behind the store block"
            ),
            Self::InvalidOutputPort {
                node_id,
                node_type,
                port,
                available,
            } => write!(
                f,
                "node '{node_id}' (type '{node_type}') has no output port '{port}', available: {available:?}"
            ),
            Self::InvalidInputPort {
                node_id,
                node_type,
                port,
                available,
            } => write!(
                f,
                "node '{node_id}' (type '{node_type}') has no input port '{port}', available: {available:?}"
            ),
            Self::MultipleInputs { node_id, actual } => write!(
                f,
                "node '{node_id}' has {actual} incoming edges (1-input-edge rule)"
            ),
            Self::EntryNodeCount { actual } => write!(
                f,
                "flow must have exactly one entry node (trigger, on_subagent_complete, or bus_consume), found {actual}"
            ),
            Self::ConditionEdgeFromNonCondition {
                node_id,
                node_type,
                port,
            } => write!(
                f,
                "edge from_port '{port}' (true/false) only allowed on 'condition' node, got '{node_id}' (type '{node_type}')"
            ),
            Self::StreamingNotToOutput { from_node, to_node } => write!(
                f,
                "streaming edge from '{from_node}' must lead to an 'output' node, got '{to_node}'"
            ),
            Self::StreamingOutputModeMismatch { node_id, actual } => write!(
                f,
                "streaming flow output node '{node_id}' must have config.mode='stream', got '{actual}'"
            ),
            Self::MultipleStreamingBranches { count } => write!(
                f,
                "flow has {count} streaming branches; only one allowed"
            ),
            Self::EdgeTypeMismatch {
                edge_id,
                side,
                edge_type,
                port_type,
            } => write!(
                f,
                "edge '{edge_id}' data_type {edge_type:?} incompatible with {side} port type {port_type:?}"
            ),
            Self::EdgePortTypesMismatch {
                from_node,
                from_port,
                from_type,
                to_node,
                to_port,
                to_type,
            } => write!(
                f,
                "edge {from_node}.{from_port} (type {from_type:?}) -> {to_node}.{to_port} (type {to_type:?}): incompatible types"
            ),
            Self::UndeclaredVariableTarget { node_id, variable } => write!(
                f,
                "node '{node_id}' output_mapping writes undeclared variable '{variable}'; \
                 declare it in the flow's variables section"
            ),
            Self::MalformedMapping {
                node_id,
                mapping,
                detail,
            } => write!(f, "node '{node_id}' {mapping} is malformed: {detail}"),
            Self::StreamProducerNotRegistered { node_id, node_type } => write!(
                f,
                "node '{node_id}' (type '{node_type}') produces a stream edge but has no \
                 registered StreamProducerAdapter"
            ),
            Self::StreamProducerWithIoMapping {
                node_id,
                node_type,
                mapping,
            } => write!(
                f,
                "node '{node_id}' (type '{node_type}') is a stream producer and cannot declare \
                 {mapping}; the streaming path does not apply io-mapping to the producer"
            ),
            Self::InvalidLoopRegion { region_id, detail } => {
                write!(f, "loop region '{region_id}' is invalid: {detail}")
            }
            Self::LoopBackOutsideRegion {
                from_node,
                from_region,
                to_node,
                to_region,
            } => {
                let named = |region: &Option<String>| match region {
                    Some(id) => format!("region '{id}'"),
                    None => "no region".to_string(),
                };
                write!(
                    f,
                    "loop_back edge '{from_node}' ({}) -> '{to_node}' ({}) does not close a loop \
                     region; both endpoints must belong to the SAME region, otherwise the edge is \
                     invisible to R4, to the toposort and to the executor",
                    named(from_region),
                    named(to_region)
                )
            }
            Self::UnknownBusInstance {
                node_id,
                node_type,
                instance_id,
            } => write!(
                f,
                "node '{node_id}' (type '{node_type}') names TentaBus instance '{instance_id}', \
                 which is not installed"
            ),
            Self::MissingBusInstance { node_id, node_type } => write!(
                f,
                "node '{node_id}' (type '{node_type}') has no TentaBus instance selected - \
                 'instance_id' is required and has no default"
            ),
            Self::BusInstanceLookupFailed => write!(
                f,
                "could not verify the flow's TentaBus instance: the installed-instance list \
                 could not be read; try saving again"
            ),
        }
    }
}

impl std::error::Error for FlowValidationError {}

/// Entry node types - the three mutually exclusive flow entries. `trigger` is
/// request-driven; `on_subagent_complete` is event-driven (the subagent reactor
/// seeds it when a sub-agent run settles); `bus_consume` is event-driven (the
/// `bus::reactor` seeds it when a fetched batch is ready on its subscribed
/// topic/group). All three are sources (0 incoming edges) and emit the seeded
/// initial envelope. R5 requires exactly one entry of either kind.
pub fn is_entry_node_type(node_type: &str) -> bool {
    matches!(
        node_type,
        "trigger" | "on_subagent_complete" | "bus_consume"
    )
}

/// Walidacja STRUKTURALNA bez rejestru adapterów (RAG E2.0 bug 4). Sprawdza
/// reguły niezależne od specyfikacji portów adaptera: R1 (każdy endpoint krawędzi
/// wskazuje na istniejący node), R5 (dokładnie jeden węzeł-entry), unikalność
/// node id i niepustość grafu. Używana przy rejestracji engine-flow gdy globalny
/// dispatcher (rejestr) nie jest jeszcze dostępny - żeby NIGDY nie persystować
/// strukturalnie niepoprawnego DAG. Gdy rejestr jest dostępny, wołamy pełne
/// `validate` (R1–R10), które ten podzbiór zawiera.
pub fn validate_structural(def: &FlowDefinition) -> Result<(), FlowValidationError> {
    let mut ids: HashSet<&str> = HashSet::with_capacity(def.nodes.len());
    for node in &def.nodes {
        if !ids.insert(node.id.as_str()) {
            return Err(FlowValidationError::UnknownAdapter {
                node_id: node.id.clone(),
                node_type: format!("duplicate node id '{}'", node.id),
            });
        }
    }

    let entry_count = def
        .nodes
        .iter()
        .filter(|n| is_entry_node_type(&n.node_type))
        .count();
    if entry_count != 1 {
        return Err(FlowValidationError::EntryNodeCount {
            actual: entry_count,
        });
    }

    for edge in &def.edges {
        if !ids.contains(edge.from.as_str()) {
            return Err(FlowValidationError::UnknownNode {
                edge_endpoint: "from",
                node_id: edge.from.clone(),
            });
        }
        if !ids.contains(edge.to.as_str()) {
            return Err(FlowValidationError::UnknownNode {
                edge_endpoint: "to",
                node_id: edge.to.clone(),
            });
        }
    }
    Ok(())
}

pub fn validate(
    def: &FlowDefinition,
    registry: &AdapterRegistry,
) -> Result<(), FlowValidationError> {
    let nodes_by_id: HashMap<&str, &crate::flow_engine::types::FlowNode> =
        def.nodes.iter().map(|n| (n.id.as_str(), n)).collect();

    // R5 entry uniqueness - exactly one entry, of either entry kind.
    let entry_count = def
        .nodes
        .iter()
        .filter(|n| is_entry_node_type(&n.node_type))
        .count();
    if entry_count != 1 {
        return Err(FlowValidationError::EntryNodeCount {
            actual: entry_count,
        });
    }

    // R2 + port shape sanity
    for node in &def.nodes {
        if let Some((_, replacement)) = RETIRED_NODE_TYPES
            .iter()
            .find(|(retired, _)| *retired == node.node_type)
        {
            return Err(FlowValidationError::RetiredAdapter {
                node_id: node.id.clone(),
                node_type: node.node_type.clone(),
                replacement,
            });
        }
        if !registry.has(&node.node_type) {
            return Err(FlowValidationError::UnknownAdapter {
                node_id: node.id.clone(),
                node_type: node.node_type.clone(),
            });
        }
    }

    crate::flow_engine::node_adapters::activity_result::validate_graph(def)
        .map_err(|error| FlowValidationError::InvalidActivityResult { detail: format!("{error:#}") })?;

    // R1, R3, R4, R6
    let mut incoming_count: HashMap<&str, usize> = HashMap::new();
    // Krawedzie liczone TAKZE per port: wezel z typowanymi wejsciami (llm) moze
    // przyjac kilka krawedzi, ale dwie na TEN SAM port to nadal blad - drugi
    // producent zostalby po cichu zignorowany przy skladaniu wejsc.
    let mut incoming_per_port: HashMap<(&str, &str), usize> = HashMap::new();
    for edge in &def.edges {
        let from_node = nodes_by_id.get(edge.from.as_str()).ok_or_else(|| {
            FlowValidationError::UnknownNode {
                edge_endpoint: "from",
                node_id: edge.from.clone(),
            }
        })?;
        let to_node =
            nodes_by_id
                .get(edge.to.as_str())
                .ok_or_else(|| FlowValidationError::UnknownNode {
                    edge_endpoint: "to",
                    node_id: edge.to.clone(),
                })?;

        let from_adapter = registry
            .get(&from_node.node_type)
            .expect("R2 enforced above");
        let to_adapter = registry.get(&to_node.node_type).expect("R2 enforced above");

        // R6: condition-port edges (`true`/`false`) tylko z node'a `condition`.
        // Sprawdzamy PRZED port-membership żeby błąd był jasny: "to nie jest
        // condition" zamiast generycznego "port not in list".
        if matches!(edge.from_port.as_str(), "true" | "false") && from_node.node_type != "condition"
        {
            return Err(FlowValidationError::ConditionEdgeFromNonCondition {
                node_id: from_node.id.clone(),
                node_type: from_node.node_type.clone(),
                port: edge.from_port.clone(),
            });
        }

        let out_ports = from_adapter.output_ports();
        if !out_ports.iter().any(|p| p.name == edge.from_port) {
            return Err(FlowValidationError::InvalidOutputPort {
                node_id: from_node.id.clone(),
                node_type: from_node.node_type.clone(),
                port: edge.from_port.clone(),
                available: out_ports.iter().map(|p| p.name.clone()).collect(),
            });
        }
        let in_ports = to_adapter.input_ports();
        if !in_ports.iter().any(|p| p.name == edge.to_port) {
            return Err(FlowValidationError::InvalidInputPort {
                node_id: to_node.id.clone(),
                node_type: to_node.node_type.clone(),
                port: edge.to_port.clone(),
                available: in_ports.iter().map(|p| p.name.clone()).collect(),
            });
        }

        // R8: typed edge compatibility. Trzy niezależne pary muszą być
        // compatible. Edge.data_type to deklaracja, NIE konwerter - gdy
        // producent Text a konsument Audio, edge.data_type cokolwiek nie
        // pomoże. `Any` na której kolwiek stronie = wildcard.
        let from_type = from_adapter.output_port_type_of(from_node, &edge.from_port);
        let to_type = to_adapter.input_port_type(&edge.to_port);
        if !from_type.compatible_with(to_type) {
            return Err(FlowValidationError::EdgePortTypesMismatch {
                from_node: from_node.id.clone(),
                from_port: edge.from_port.clone(),
                from_type,
                to_node: to_node.id.clone(),
                to_port: edge.to_port.clone(),
                to_type,
            });
        }
        let edge_id = edge
            .id
            .clone()
            .unwrap_or_else(|| format!("{}->{}", edge.from, edge.to));
        if !edge.data_type.compatible_with(from_type) {
            return Err(FlowValidationError::EdgeTypeMismatch {
                edge_id: edge_id.clone(),
                side: "from",
                edge_type: edge.data_type,
                port_type: from_type,
            });
        }
        if !edge.data_type.compatible_with(to_type) {
            return Err(FlowValidationError::EdgeTypeMismatch {
                edge_id,
                side: "to",
                edge_type: edge.data_type,
                port_type: to_type,
            });
        }

        // R4 counts only forward edges. The inline loop-region back edge feeds
        // the entry node a second time but is NOT a structural input - without
        // this exclusion the entry node would always read as 2-input and fail
        // the 1-input-edge rule.
        //
        // That exemption is earned by the region, so it is checked HERE, at the
        // point where it is granted, and BEFORE R4/R7 read the counts: a
        // `loop_back` edge that does not close one region would otherwise be an
        // edge nothing sees - not R4, not the toposort, not the executor's
        // input collection - while still feeding R7's region-exit waiver.
        if edge.is_loop_back() {
            if from_node.region.is_none() || from_node.region != to_node.region {
                return Err(FlowValidationError::LoopBackOutsideRegion {
                    from_node: from_node.id.clone(),
                    from_region: from_node.region.clone(),
                    to_node: to_node.id.clone(),
                    to_region: to_node.region.clone(),
                });
            }
        } else {
            *incoming_count.entry(to_node.id.as_str()).or_insert(0) += 1;
            *incoming_per_port
                .entry((to_node.id.as_str(), edge.to_port.as_str()))
                .or_insert(0) += 1;
        }
    }

    // R4: an entry node has 0 incoming (it is the flow source), every non-entry
    // node ≤1. Wyjątek: `combine` to fan-in node ktory z definicji konsumuje N
    // incoming edges (kazdy z osobnego brancha) i czeka na wszystkie zanim
    // wyemituje swoj single text output. Walidacja R4 nie liczy go.
    for node in &def.nodes {
        let count = incoming_count.get(node.id.as_str()).copied().unwrap_or(0);
        if is_entry_node_type(&node.node_type) {
            if count > 0 {
                return Err(FlowValidationError::MultipleInputs {
                    node_id: node.id.clone(),
                    actual: count,
                });
            }
            continue;
        }
        if node.node_type == "combine" {
            continue;
        }
        // `rag_accumulate` collects one search round: the vector branch and the
        // graph branch leave the round's entry side by side and meet here.
        if node.node_type == "rag_accumulate" {
            continue;
        }
        // `text_extract` stoi na fan-inie z `document_router`: zbiera krawędzie z
        // portów `text` ORAZ `unknown`, ale router aktywuje DOKŁADNIE jeden port
        // (lustro combine), więc w runtime zawsze żyje co najwyżej jedna krawędź.
        // Zwolnienie z R4 pozwala kierować nieobsługiwany typ (`unknown`) w ten sam
        // węzeł, który dla tekstu dekoduje treść, a dla nieznanego binarnego rzuca
        // twardy błąd ingestu - zamiast cichego placeholdera w indeksie.
        if node.node_type == "text_extract" {
            continue;
        }
        // `llm` ma typowane porty per modalnosc (`in`/`image`/`audio`), a jedna
        // tura multimodalna to LEGALNIE kilka krawedzi naraz: prompt tekstowy z
        // jednej galezi i zdjecie z drugiej skladaja sie na jedna wiadomosc
        // uzytkownika. Bez zwolnienia z R4 obrazu nie da sie podpiac inaczej niz
        // zamiast tekstu - czyli model dostawalby zdjecie bez pytania.
        //
        // Zwolnienie jest jednak WYLACZNIE od liczby krawedzi na wezel, nie na
        // port: dwa zrodla wpiete w ten sam port to nadal blad, bo `merge_inputs`
        // wybralby jedno z nich na baze, a drugie przepadloby bez sladu.
        if node.node_type == "llm" {
            if let Some((port, actual)) = incoming_per_port
                .iter()
                .filter(|((n, _), _)| *n == node.id.as_str())
                .find(|(_, c)| **c > 1)
                .map(|((_, p), c)| ((*p).to_string(), *c))
            {
                tracing::debug!(node = %node.id, port = %port, actual, "llm port has multiple producers");
                return Err(FlowValidationError::MultipleInputs {
                    node_id: node.id.clone(),
                    actual,
                });
            }
            continue;
        }
        // `output` ma 6 typed input portow (text/audio/image/video/embedding
        // /other) - kazdy branch flow moze emitowac inny typ jednoczesnie
        // (np. text z LLM + audio z TTS w streamingu). Wymaga zwolnienia z
        // 1-input-edge.
        if node.node_type == "output" {
            continue;
        }
        if count > 1 {
            return Err(FlowValidationError::MultipleInputs {
                node_id: node.id.clone(),
                actual: count,
            });
        }
    }

    // R7: streaming end-shape (Stage 3d Krok 2d update - chain support).
    //
    // Reguła: edge `from_port="stream"` może iść albo bezpośrednio do
    // `output(mode=stream)`, albo do streaming-aware node'a (np. pii_filter,
    // tts_stream_bridge), który dalej feeduje stream chain - chain musi się
    // ostatecznie zakończyć na `output(mode=stream)`.
    //
    // - producent stream edge'a może mieć dwa wyjścia (np. `stream` + `full`
    //   dla mixed blocking + streaming flow), ale `from_port="stream"`
    //   może być tylko jeden.
    // - intermediate chain nodes wykrywane przez walk po `from_port="stream"`
    //   edges. Każdy intermediate node MUSI być w streaming_adapters slot
    //   rejestru (lookup w executor - runtime fail, R7 sprawdza tylko
    //   strukturę chain'a).
    let stream_edges: Vec<_> = def
        .edges
        .iter()
        .filter(|e| e.from_port == "stream")
        .collect();

    // R7 multi-branch guard (luzny dla typed-output node'a):
    //
    // 1. Per-node: max 1 wychodzący edge z `from_port="stream"` POZA
    //    `output` node - output ma 6 typed input portow i moze przyjac
    //    rownolegle stream tekstu (LLM→PII→output.text) plus stream
    //    audio (TTS_bridge→output.audio). Stara reguła zakazywała tej
    //    konfiguracji bo runtime executor fold'owal jeden chain;
    //    chain-merge wraca w nastepnym kroku ale topologia juz jest
    //    legalna w GUI.
    //
    // 2. Per-flow: dowolna liczba niezaleznych producerów stream'u DOZWOLONA
    //    pod warunkiem ze WSZYSTKIE konczacych sie chainów wpadaja do
    //    `output` node. Sprawdzamy w walk-chain ponizej.
    let mut stream_out_count: HashMap<&str, usize> = HashMap::new();
    let mut stream_in_count: HashMap<&str, usize> = HashMap::new();
    for edge in &stream_edges {
        *stream_out_count.entry(edge.from.as_str()).or_insert(0) += 1;
        *stream_in_count.entry(edge.to.as_str()).or_insert(0) += 1;
    }
    // Mapa node_id -> typ; potrzebna zeby wykluczyc output z per-node limitu
    // (wszystkie inne typy wciaz max 1 stream out).
    let node_type_by_id: HashMap<&str, &str> = def
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n.node_type.as_str()))
        .collect();
    for (node_id, count) in &stream_out_count {
        if *count > 1 {
            let nt = node_type_by_id.get(node_id).copied().unwrap_or("");
            // Tylko output moze miec wiele wychodzacych stream edges (i nawet
            // to nie ma sensu - output to terminal sink - ale defensywnie
            // zostawiamy dziure bo R7 sprawdza tez ze terminal.from_port=
            // stream prowadzi do output, co dla output samego siebie nie
            // ma jak skomponowac).
            if nt != "output" {
                return Err(FlowValidationError::MultipleStreamingBranches { count: *count });
            }
        }
    }

    // Walk chain dla KAŻDEGO niezaleznego producenta stream'u. Producent =
    // node z >=1 wychodzacym stream edge ale BEZ wchodzacego stream edge
    // (intermediate w chain'ie ma incoming + outgoing stream → caly chain
    // policzymy raz od jego producenta). Multi-producer pozwala na
    // rownolegly stream tekstu i audio do output (output ma 6 typed input
    // portow). Runtime executor jeszcze nie skleja N strumieni w jeden
    // wynik klienta - to wraca w follow-up; walidacja juz akceptuje
    // topologie.
    let producers: Vec<&str> = stream_out_count
        .keys()
        .copied()
        .filter(|node_id| !stream_in_count.contains_key(*node_id))
        .collect();
    // The exit node of an inline loop region is itself a valid stream producer:
    // the region is the contracted producer unit (its `llm` member is the real
    // token source). Such a node need not implement `StreamProducerAdapter` -
    // the executor drives the region's streaming runner. A region exit is the
    // source of that region's `loop_back` edge.
    let region_exit_ids: HashSet<&str> = def
        .edges
        .iter()
        .filter(|e| e.is_loop_back())
        .map(|e| e.from.as_str())
        .collect();

    for producer in producers {
        // §3.11 B - the head of a stream chain must be a registered
        // `StreamProducerAdapter` (LLM is one such producer). R7 no longer
        // assumes node_type=="llm" - any registered producer is accepted.
        let producer_node = nodes_by_id[producer];
        let is_region_exit = region_exit_ids.contains(producer);
        if !is_region_exit && !registry.is_stream_producer(&producer_node.node_type) {
            return Err(FlowValidationError::StreamProducerNotRegistered {
                node_id: producer_node.id.clone(),
                node_type: producer_node.node_type.clone(),
            });
        }
        // §3.12: the streaming dispatch path drives the producer via
        // `produce_stream(node, ...)` with the raw config - io-mapping never
        // overlays there. Forbid it so a savable flow cannot behave one way in
        // blocking dispatch and silently no-op the mapping in streaming.
        if producer_node.config.get("input_mapping").is_some() {
            return Err(FlowValidationError::StreamProducerWithIoMapping {
                node_id: producer_node.id.clone(),
                node_type: producer_node.node_type.clone(),
                mapping: "input_mapping",
            });
        }
        if producer_node.config.get("output_mapping").is_some() {
            return Err(FlowValidationError::StreamProducerWithIoMapping {
                node_id: producer_node.id.clone(),
                node_type: producer_node.node_type.clone(),
                mapping: "output_mapping",
            });
        }
        let mut seen: HashSet<&str> = HashSet::new();
        let mut current_id = producer;
        seen.insert(current_id);
        loop {
            let next_edge = def
                .edges
                .iter()
                .find(|e| e.from == current_id && e.from_port == "stream");
            let Some(edge) = next_edge else {
                let last_node = nodes_by_id[current_id];
                if last_node.node_type != "output" {
                    return Err(FlowValidationError::StreamingNotToOutput {
                        from_node: current_id.to_string(),
                        to_node: "<chain end without output sink>".to_string(),
                    });
                }
                break;
            };
            let to_node = nodes_by_id[edge.to.as_str()];
            if to_node.node_type == "output" {
                let mode = to_node
                    .config
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if mode != "stream" {
                    return Err(FlowValidationError::StreamingOutputModeMismatch {
                        node_id: to_node.id.clone(),
                        actual: mode.to_string(),
                    });
                }
                break;
            }
            if !seen.insert(edge.to.as_str()) {
                return Err(FlowValidationError::StreamingNotToOutput {
                    from_node: edge.from.clone(),
                    to_node: format!("{} (cycle)", edge.to),
                });
            }
            current_id = edge.to.as_str();
        }
    }

    // R10: output_mapping targets must be declared variables (§3.12). Absent
    // `variables` section = empty allow-set, so any output_mapping is rejected.
    let declared: HashSet<&str> = def.variables.iter().map(|v| v.name.as_str()).collect();
    for node in &def.nodes {
        validate_mapping_shape(node, "input_mapping")?;
        let Some(mapping) = node.config.get("output_mapping") else {
            continue;
        };
        let obj = mapping
            .as_object()
            .ok_or_else(|| FlowValidationError::MalformedMapping {
                node_id: node.id.clone(),
                mapping: "output_mapping",
                detail: "must be an object {variable: \"<CEL>\"}".to_string(),
            })?;
        for (variable, expr) in obj {
            if !expr.is_string() {
                return Err(FlowValidationError::MalformedMapping {
                    node_id: node.id.clone(),
                    mapping: "output_mapping",
                    detail: format!("value for '{variable}' must be a CEL string"),
                });
            }
            if !declared.contains(variable.as_str()) {
                return Err(FlowValidationError::UndeclaredVariableTarget {
                    node_id: node.id.clone(),
                    variable: variable.clone(),
                });
            }
        }
    }

    // R11: inline loop-region integrity.
    validate_loop_regions(def)?;

    Ok(())
}

/// plan-app-platform §3.3 save-time validation: every `bus_consume`/
/// `bus_publish`/`bus_transform` node's `instance_id` must name an INSTALLED
/// TentaBus instance. `installed` is the caller's already-fetched set of
/// installed instance ids (e.g. `db::repository::list_package_instances(db,
/// BusInstanceId::PACKAGE_ID)`'s addon_ids) - kept DB-free like the rest of
/// this module's `validate`, so it stays unit-testable without a database;
/// `FlowDispatcher::validate_flow` is the DB-aware wrapper callers use.
///
/// Deliberately NOT part of `validate()` above: `validate()` has no DB
/// handle and is also the defense-in-depth check `CompiledFlow::compile`
/// runs on every load from DB for cheap, in-process re-validation - re-
/// querying installed instances on every flow load/execution would be a
/// needless DB round trip for a fact that can only change at
/// install/uninstall time, far rarer than a flow run. Callers that DO have a
/// DB handle (the save-flow handler) call this separately.
///
/// A MISSING or malformed `instance_id` is not this function's job: `Consume
/// Config::from_config` (bus_consume, parsed by `bus::reactor`) and each
/// node's own `execute` (bus_publish/bus_transform) already reject that at
/// their own trust boundary - this only catches a syntactically well-formed
/// id that names nothing installed.
pub fn validate_bus_instances(
    def: &FlowDefinition,
    installed: &HashSet<String>,
) -> Result<(), FlowValidationError> {
    for node in &def.nodes {
        let Some(instance_id) = bus_node_instance_id(node) else {
            continue;
        };
        // Trimmed to match each node adapter's own parse (`bus_publish.rs`'s
        // `topic` pattern: `.map(str::trim)` before `BusInstanceId::parse`).
        // Comparing the RAW value here would reject at save time an id that
        // the very same flow accepts at run time - a padded id would round
        // trip through the engine but never get past the save handler.
        let instance_id = instance_id.trim();
        if instance_id.is_empty() {
            return Err(FlowValidationError::MissingBusInstance {
                node_id: node.id.clone(),
                node_type: node.node_type.clone(),
            });
        }
        if !installed.contains(instance_id) {
            return Err(FlowValidationError::UnknownBusInstance {
                node_id: node.id.clone(),
                node_type: node.node_type.clone(),
                instance_id: instance_id.to_string(),
            });
        }
    }
    Ok(())
}

/// A `bus_consume`/`bus_publish`/`bus_transform` node's `instance_id`, if the
/// node has that type AND the key is present as a string. An ABSENT key is
/// `None` (each node's own `execute`/`from_config` raises the required-field
/// error at its own trust boundary). An EMPTY string is `Some("")`, NOT
/// `None` - it must reach `validate_bus_instances` so the save is rejected
/// with `MissingBusInstance` rather than silently stored; an earlier version
/// of this comment claimed empty was `None`, which the code never did.
fn bus_node_instance_id(node: &crate::flow_engine::types::FlowNode) -> Option<&str> {
    if !matches!(
        node.node_type.as_str(),
        "bus_consume" | "bus_publish" | "bus_transform"
    ) {
        return None;
    }
    node.config.get("instance_id").and_then(|v| v.as_str())
}

/// Whether `def` has at least one `bus_*` node with a (syntactically
/// present) `instance_id` - `FlowDispatcher::validate_flow` checks this
/// BEFORE querying installed instances, so a flow that names no TentaBus
/// instance at all is never affected by a `list_package_instances` failure
/// (it never even runs the query).
pub fn flow_references_a_bus_instance(def: &FlowDefinition) -> bool {
    def.nodes
        .iter()
        .any(|node| bus_node_instance_id(node).is_some())
}

/// R11 - inline loop-region integrity. Runs after the edge pass, which has
/// already rejected every `loop_back` edge that does not span ONE region; the
/// early return on "no node carries a region" is therefore not a hole - a graph
/// without regions provably has no back edges left. For every distinct
/// `FlowNode.region` id:
///   * exactly one `loop_back` edge, both endpoints in this region;
///   * the back edge's target (entry) and source (exit) are members;
///   * no forward (non-loop_back) edge crosses the region boundary except an
///     external edge INTO the entry and an external edge OUT of the exit;
///   * the entry's `loop_max_iterations` (if set) is within the hard cap.
///
/// Runs after R1 (endpoints exist), so node lookups here are infallible.
fn validate_loop_regions(def: &FlowDefinition) -> Result<(), FlowValidationError> {
    use std::collections::BTreeMap;

    // region id → member node ids.
    let mut members: BTreeMap<&str, HashSet<&str>> = BTreeMap::new();
    for node in &def.nodes {
        if let Some(region_id) = node.region.as_deref() {
            members
                .entry(region_id)
                .or_default()
                .insert(node.id.as_str());
        }
    }
    if members.is_empty() {
        return Ok(());
    }

    let region_of: HashMap<&str, &str> = def
        .nodes
        .iter()
        .filter_map(|n| n.region.as_deref().map(|r| (n.id.as_str(), r)))
        .collect();

    for (region_id, region_members) in &members {
        // Exactly one back edge touching this region.
        let back_edges: Vec<_> = def
            .edges
            .iter()
            .filter(|e| {
                e.is_loop_back()
                    && (region_members.contains(e.from.as_str())
                        || region_members.contains(e.to.as_str()))
            })
            .collect();
        if back_edges.len() != 1 {
            return Err(FlowValidationError::InvalidLoopRegion {
                region_id: region_id.to_string(),
                detail: format!(
                    "expected exactly one loop_back edge, found {}",
                    back_edges.len()
                ),
            });
        }
        let back = back_edges[0];
        if !region_members.contains(back.from.as_str())
            || !region_members.contains(back.to.as_str())
        {
            return Err(FlowValidationError::InvalidLoopRegion {
                region_id: region_id.to_string(),
                detail: "loop_back edge must connect two nodes of the same region".to_string(),
            });
        }
        let entry = back.to.as_str();
        let exit = back.from.as_str();

        // No forward edge crosses the region boundary except INTO entry / OUT of
        // exit. A forward edge with exactly one endpoint in the region is a
        // crossing; it is legal only when that endpoint is entry (incoming) or
        // exit (outgoing).
        for edge in def.edges.iter().filter(|e| !e.is_loop_back()) {
            let from_in = region_members.contains(edge.from.as_str());
            let to_in = region_members.contains(edge.to.as_str());
            if from_in == to_in {
                // Wholly inside or wholly outside. A wholly-inside edge must not
                // join two different regions' members.
                if from_in && region_of.get(edge.from.as_str()) != region_of.get(edge.to.as_str()) {
                    return Err(FlowValidationError::InvalidLoopRegion {
                        region_id: region_id.to_string(),
                        detail: "an internal edge connects nodes of different regions".to_string(),
                    });
                }
                continue;
            }
            if to_in && edge.to.as_str() != entry {
                return Err(FlowValidationError::InvalidLoopRegion {
                    region_id: region_id.to_string(),
                    detail: format!(
                        "external edge enters region at non-entry node '{}'",
                        edge.to
                    ),
                });
            }
            if from_in && edge.from.as_str() != exit {
                return Err(FlowValidationError::InvalidLoopRegion {
                    region_id: region_id.to_string(),
                    detail: format!(
                        "external edge leaves region at non-exit node '{}'",
                        edge.from
                    ),
                });
            }
        }

        // Iteration cap.
        if let Some(entry_node) = def.nodes.iter().find(|n| n.id == entry) {
            if let Some(max) = entry_node
                .config
                .get("loop_max_iterations")
                .and_then(|v| v.as_i64())
            {
                if max > crate::flow_engine::cache::LOOP_REGION_MAX_ITERATIONS_CAP as i64 {
                    return Err(FlowValidationError::InvalidLoopRegion {
                        region_id: region_id.to_string(),
                        detail: format!(
                            "loop_max_iterations {max} exceeds cap {}",
                            crate::flow_engine::cache::LOOP_REGION_MAX_ITERATIONS_CAP
                        ),
                    });
                }
            }
        }
    }
    Ok(())
}

/// Shared shape check for io-mapping declarations: the key must hold an object
/// of `{name: "<CEL string>"}`. Reused for `input_mapping` (R10 does not gate
/// its keys - they target node config, not variables - but the shape must be
/// well-formed so the executor's overlay cannot misfire silently).
fn validate_mapping_shape(
    node: &crate::flow_engine::types::FlowNode,
    mapping: &'static str,
) -> Result<(), FlowValidationError> {
    let Some(value) = node.config.get(mapping) else {
        return Ok(());
    };
    let obj = value
        .as_object()
        .ok_or_else(|| FlowValidationError::MalformedMapping {
            node_id: node.id.clone(),
            mapping,
            detail: "must be an object {key: \"<CEL>\"}".to_string(),
        })?;
    for (key, expr) in obj {
        if !expr.is_string() {
            return Err(FlowValidationError::MalformedMapping {
                node_id: node.id.clone(),
                mapping,
                detail: format!("value for '{key}' must be a CEL string"),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow_engine::node_adapters::{
        BusConsumeNodeAdapter, BusTransformNodeAdapter, ConditionNodeAdapter, LlmNodeAdapter,
        OnSubagentCompleteNodeAdapter, OutputNodeAdapter, TriggerNodeAdapter,
    };
    use std::sync::Arc;

    fn registry() -> AdapterRegistry {
        let mut r = AdapterRegistry::new();
        r.register(Arc::new(TriggerNodeAdapter::new()));
        r.register(Arc::new(OnSubagentCompleteNodeAdapter::new()));
        r.register(Arc::new(BusConsumeNodeAdapter::new()));
        r.register(Arc::new(BusTransformNodeAdapter::new()));
        r.register(Arc::new(OutputNodeAdapter::new()));
        r.register(Arc::new(ConditionNodeAdapter::new()));
        r.register_llm(Arc::new(LlmNodeAdapter::new()));
        r
    }

    fn parse(json: &str) -> FlowDefinition {
        serde_json::from_str(json).unwrap()
    }

    // -------------------------------------------------------------------
    // plan-app-platform §3.3 - save-time bus instance validation
    // -------------------------------------------------------------------

    #[test]
    fn validate_bus_instances_rejects_an_uninstalled_instance() {
        let def = parse(
            r#"{"nodes":[
                {"id":"c","type":"bus_consume","config":{
                    "instance_id":"tentabus-bbbbbbbb","topic":"t","group":"g"
                }},
                {"id":"o","type":"output","config":{}}
            ],"edges":[
                {"from":"c","to":"o","from_port":"message","to_port":"text"}
            ]}"#,
        );
        let installed: HashSet<String> = ["tentabus-aaaaaaaa".to_string()].into_iter().collect();
        let err = validate_bus_instances(&def, &installed).unwrap_err();
        let text = err.to_string();
        match err {
            FlowValidationError::UnknownBusInstance {
                node_id,
                node_type,
                instance_id,
            } => {
                assert_eq!(node_id, "c");
                assert_eq!(node_type, "bus_consume");
                assert_eq!(instance_id, "tentabus-bbbbbbbb");
            }
            other => panic!("expected UnknownBusInstance, got: {other:?}"),
        }
        assert!(text.contains("tentabus-bbbbbbbb"));
        assert!(text.contains("not installed"));
    }

    // -------------------------------------------------------------------
    // R11 - a `loop_back` edge is an EXEMPTION, and it has to be earned
    // -------------------------------------------------------------------

    /// The same hole from the other side: one endpoint in a region, the other
    /// outside. Nothing declares which region such an edge belongs to, and R11's
    /// per-region filter (`touches a member`) would treat it as that region's
    /// back edge - accepting a "loop" that leaves the region.
    #[test]
    fn r11_rejects_a_loop_back_edge_straddling_the_region_boundary() {
        let def = parse(
            r#"{"nodes":[
                {"id":"t","type":"trigger","config":{}},
                {"id":"m","type":"llm","region":"r","config":{}},
                {"id":"o","type":"output","config":{}}
            ],"edges":[
                {"from":"t","to":"m","from_port":"text","to_port":"in"},
                {"from":"m","to":"o","from_port":"full","to_port":"text"},
                {"from":"t","to":"m","from_port":"text","to_port":"in","kind":"loop_back"}
            ]}"#,
        );
        let err = validate(&def, &registry()).unwrap_err();
        match err {
            FlowValidationError::LoopBackOutsideRegion {
                from_region,
                to_region,
                ..
            } => {
                assert_eq!(from_region, None);
                assert_eq!(to_region.as_deref(), Some("r"));
            }
            other => panic!("expected LoopBackOutsideRegion, got: {other:?}"),
        }
    }

    #[test]
    fn rejects_multi_input_edge() {
        // Output node jest zwolniony z R4 (multi-modal sink), wiec pivotem
        // testu staje sie LLM ktory MUSI miec dokladnie 1 incoming.
        let def = parse(
            r#"{
                "nodes":[
                    {"id":"t","type":"trigger","config":{}},
                    {"id":"c","type":"condition","config":{}},
                    {"id":"l","type":"llm","config":{"model":"m"}},
                    {"id":"o","type":"output","config":{}}
                ],
                "edges":[
                    {"from":"t","to":"c","from_port":"text"},
                    {"from":"c","to":"l","from_port":"true"},
                    {"from":"c","to":"l","from_port":"false"},
                    {"from":"l","to":"o","to_port":"text"}
                ]
            }"#,
        );
        let err = validate(&def, &registry()).unwrap_err();
        assert!(matches!(err, FlowValidationError::MultipleInputs { .. }));
    }

    #[test]
    fn r10_rejects_output_mapping_to_undeclared_variable() {
        let def = parse(
            r#"{
                "nodes":[
                    {"id":"t","type":"trigger","config":{}},
                    {"id":"o","type":"output","config":{"output_mapping":{"answer":"payload"}}}
                ],
                "edges":[
                    {"from":"t","to":"o","from_port":"text","to_port":"text"}
                ]
            }"#,
        );
        let err = validate(&def, &registry()).unwrap_err();
        assert!(
            matches!(
                err,
                FlowValidationError::UndeclaredVariableTarget { ref variable, .. } if variable == "answer"
            ),
            "got {err:?}"
        );
    }

}
